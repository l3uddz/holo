use std::time::Instant;

use holo_docker::overview::{Overview, ServiceRow, StackOverview};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::{ListState, TableState};

use crate::action::{Action, CHECK_ID, Destination};
use crate::backups::{Backups, RunRow};
use crate::form::{FieldValue, Form, edit_text};
use crate::menu::{self, Menu, RunAction};
use crate::output::Output;
use crate::palette::Catalog;
use crate::refresh::Snapshot;

const SELECT_RUN: &str = "Select a backup run first.";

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
    fn row_at(&self, position: Position) -> Option<usize> {
        if !self.content.contains(position) {
            return None;
        }
        let index = self.offset + usize::from(position.y - self.content.y);
        (index < self.row_count).then_some(index)
    }

    fn beside_row(&self, index: usize) -> Option<Position> {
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
    fn at(&self, position: Position) -> Option<(Pane, &PaneArea)> {
        [
            (Pane::Stacks, &self.stacks),
            (Pane::Services, &self.services),
            (Pane::Backups, &self.backups),
            (Pane::Output, &self.output),
        ]
        .into_iter()
        .find(|(_, pane)| pane.bounds.contains(position))
    }

    fn row_at(&self, position: Position) -> Option<(Pane, usize)> {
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
                    self.backups.refresh(facts, filter.as_deref());
                }
            }
            Err(err) => self.refresh(Err(err)),
        }
    }

    pub(crate) fn poll_remote(&mut self) {
        let filter = self.filter_query(Pane::Backups).map(str::to_owned);
        self.backups.poll_remote_with(filter.as_deref());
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

    fn toggle_backups(&mut self) -> Effect {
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

    fn refresh_now(&mut self) -> Effect {
        if self.show_backups {
            self.backups.request_remote();
            self.hint = None;
        }
        Effect::Refresh
    }

    fn cycle_focus(&mut self, backwards: bool) {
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

    fn selected_service(&self) -> Option<&ServiceRow> {
        if self.focus != Pane::Services {
            return None;
        }
        self.selected_row().filter(|row| row.directory.is_some())
    }

    fn selected_row(&self) -> Option<&ServiceRow> {
        self.visible_services()
            .get(self.services.selected()?)
            .copied()
    }

    fn selected_backup(&self) -> Option<&RunRow> {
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

    fn update_filter(&mut self, pane: Pane, update: impl FnOnce(&mut Option<PaneFilter>)) {
        let previous = self.selected_name_in(pane);
        let previous_service = (pane == Pane::Stacks)
            .then(|| self.selected_row().map(|row| row.name.clone()))
            .flatten();
        update(&mut self.filter);
        self.reselect_in(pane, previous.as_deref(), previous_service.as_deref());
    }

    fn start_filter(&mut self) {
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

    fn finish_filter_edit(&mut self) {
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

    fn clear_filter(&mut self) {
        let Some(pane) = self.filter.as_ref().map(|filter| filter.pane) else {
            return;
        };
        self.update_filter(pane, |filter| *filter = None);
    }

    fn make_form(&self, index: usize) -> Option<Form> {
        let entry = self.catalog.entries.get(index)?;
        let stack = self.selected_stack().map(|stack| stack.name.as_str());
        let service = stack
            .zip(self.selected_service())
            .map(|(stack, row)| format!("{stack}/{}", row.name));
        Some(Form::new(index, entry, stack, service.as_deref()))
    }

    fn form_for_path(&self, path: &str) -> Option<Form> {
        let index = self
            .catalog
            .entries
            .iter()
            .position(|entry| entry.path == path)?;
        self.make_form(index)
    }

    fn select_row(&mut self, pane: Pane, index: usize) {
        match pane {
            Pane::Stacks => self.select_stack(Some(index)),
            Pane::Services => self.services.select(Some(index)),
            Pane::Backups => self.backups.selection.select(Some(index)),
            Pane::Output => {}
        }
    }

    const fn dialog_open(&self) -> bool {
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

    fn select_stack(&mut self, next: Option<usize>) {
        if next != self.stacks.selected() {
            if self.active_filter(Pane::Services).is_some() {
                self.filter = None;
            }
            self.stacks.select(next);
            self.reset_services();
        }
    }

    fn move_selection(&mut self, pane: Pane, movement: Move) {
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
enum Move {
    Up,
    Down,
    First,
    Last,
}

impl Move {
    fn index(self, selected: Option<usize>, len: usize) -> Option<usize> {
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

enum MouseEffect {
    None,
    Scroll(Pane, Move),
    Click(Pane, Option<usize>),
    OpenMenu(Position),
    Dialog(KeyCode),
}

fn mouse_effect(app: &App, event: MouseEvent) -> MouseEffect {
    let position = Position::new(event.column, event.row);
    match (event.kind, app.dialog_open()) {
        (MouseEventKind::ScrollUp, true) => MouseEffect::Dialog(KeyCode::Up),
        (MouseEventKind::ScrollDown, true) => MouseEffect::Dialog(KeyCode::Down),
        (MouseEventKind::ScrollUp, false) => scroll_pane(app, position, Move::Up),
        (MouseEventKind::ScrollDown, false) => scroll_pane(app, position, Move::Down),
        (MouseEventKind::Down(MouseButton::Right), false) => MouseEffect::OpenMenu(position),
        (MouseEventKind::Down(MouseButton::Left), false) => app
            .pane_areas
            .at(position)
            .filter(|(_, area)| area.content.contains(position))
            .map_or(MouseEffect::None, |(pane, area)| {
                MouseEffect::Click(pane, area.row_at(position))
            }),
        _ => MouseEffect::None,
    }
}

fn scroll_pane(app: &App, position: Position, movement: Move) -> MouseEffect {
    app.pane_areas
        .at(position)
        .map_or(MouseEffect::None, |(pane, _)| {
            MouseEffect::Scroll(pane, movement)
        })
}

pub(crate) fn mouse(app: &mut App, event: MouseEvent) -> Effect {
    if app.too_small {
        return Effect::None;
    }
    if matches!(event.kind, MouseEventKind::Down(_)) && app.is_editing_filter() {
        app.finish_filter_edit();
    }
    if matches!(app.overlay, Some(Overlay::Menu(_)))
        && matches!(event.kind, MouseEventKind::Down(_) | MouseEventKind::Moved)
    {
        return menu_mouse(app, event);
    }
    match mouse_effect(app, event) {
        MouseEffect::Scroll(Pane::Output, Move::Up) => app.output.scroll(-3),
        MouseEffect::Scroll(Pane::Output, Move::Down) => app.output.scroll(3),
        MouseEffect::Scroll(pane, movement) => app.move_selection(pane, movement),
        MouseEffect::Click(pane, row) => {
            app.focus = pane;
            if let Some(index) = row {
                app.select_row(pane, index);
            }
        }
        MouseEffect::OpenMenu(position) => return open_menu_at(app, position),
        MouseEffect::Dialog(code) => {
            // A dialog is open, so `dialog_key` handles the key.
            return dialog_key(app, KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap_or(Effect::None);
        }
        MouseEffect::None => return Effect::None,
    }
    app.hint = None;
    Effect::None
}

fn menu_mouse(app: &mut App, event: MouseEvent) -> Effect {
    let Some(Overlay::Menu(menu)) = &mut app.overlay else {
        return Effect::None;
    };
    let position = Position::new(event.column, event.row);
    match event.kind {
        MouseEventKind::Down(button) if !menu.bounds.contains(position) => {
            app.overlay = None;
            if button == MouseButton::Right {
                return open_menu_at(app, position);
            }
            Effect::None
        }
        MouseEventKind::Down(MouseButton::Left) => menu
            .item_at(position)
            .map_or(Effect::None, |index| run_menu_item(app, index)),
        MouseEventKind::Moved => {
            if let Some(index) = menu.item_at(position) {
                menu.selection.select(Some(index));
            }
            Effect::None
        }
        _ => Effect::None,
    }
}

fn open_menu_at(app: &mut App, position: Position) -> Effect {
    if let Some((pane, index)) = app.pane_areas.row_at(position) {
        app.focus = pane;
        app.select_row(pane, index);
        open_menu(app, position);
    }
    Effect::None
}

fn open_selected_menu(app: &mut App) -> Effect {
    let anchor = match app.focus {
        Pane::Stacks => app
            .stacks
            .selected()
            .and_then(|index| app.pane_areas.stacks.beside_row(index)),
        Pane::Services => app
            .services
            .selected()
            .and_then(|index| app.pane_areas.services.beside_row(index)),
        Pane::Backups if app.selected_backup().is_none() => {
            app.hint = Some(SELECT_RUN.into());
            None
        }
        Pane::Backups => app
            .backups
            .selection
            .selected()
            .and_then(|index| app.pane_areas.backups.beside_row(index)),
        Pane::Output => None,
    };
    if let Some(anchor) = anchor {
        open_menu(app, anchor);
    }
    Effect::None
}

fn open_menu(app: &mut App, anchor: Position) {
    if action_running(app) {
        return;
    }
    let menu = match app.focus {
        Pane::Backups => app.selected_backup().map(|row| Menu::for_run(row, anchor)),
        Pane::Stacks | Pane::Services => stack_menu(app, anchor),
        Pane::Output => None,
    };
    if let Some(menu) = menu {
        app.overlay = Some(Overlay::Menu(menu));
        app.hint = None;
    }
}

fn stack_menu(app: &App, anchor: Position) -> Option<Menu> {
    let stack = app.selected_stack()?;
    let service = match app.focus {
        Pane::Services => Some(app.selected_row()?),
        _ => None,
    };
    Some(Menu::new(stack, service, anchor, |path| {
        app.form_for_path(path)?.submit(&app.catalog).ok()
    }))
}

pub(crate) fn key(app: &mut App, key: KeyEvent) -> Effect {
    if key.kind == KeyEventKind::Release {
        return Effect::None;
    }
    if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
        return ctrl_c(app, key.kind);
    }
    if !accepts_key(app, key) {
        return Effect::None;
    }
    if key.kind == KeyEventKind::Press && key.code == KeyCode::Char('q') && !editing(app) {
        return quit(app);
    }
    if app.too_small && (key.code != KeyCode::Esc || key.kind != KeyEventKind::Press) {
        return Effect::None;
    }
    if let Some(effect) = dialog_key(app, key) {
        return effect;
    }
    if app.is_editing_filter() {
        return filter_key(app, key);
    }
    navigate(app, key)
}

fn ctrl_c(app: &mut App, kind: KeyEventKind) -> Effect {
    if kind != KeyEventKind::Press {
        return Effect::None;
    }
    if let Some(effect) = dialog_key(app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)) {
        return effect;
    }
    if app.is_editing_filter() {
        app.clear_filter();
        return Effect::None;
    }
    if app.output.running() {
        Effect::Interrupt
    } else {
        Effect::Quit
    }
}

fn editing(app: &App) -> bool {
    !app.too_small
        && (matches!(
            app.overlay,
            Some(Overlay::Palette(_) | Overlay::Form { .. })
        ) || app.is_editing_filter())
}

fn accepts_key(app: &App, key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        || (key.code == KeyCode::Char('u')
            && key.modifiers == KeyModifiers::CONTROL
            && editing(app))
}

fn filter_key(app: &mut App, key: KeyEvent) -> Effect {
    let Some(pane) = app
        .filter
        .as_ref()
        .filter(|filter| filter.editing)
        .map(|filter| filter.pane)
    else {
        return Effect::None;
    };
    match key.code {
        KeyCode::Esc if key.kind == KeyEventKind::Press => app.clear_filter(),
        KeyCode::Enter if key.kind == KeyEventKind::Press => app.finish_filter_edit(),
        KeyCode::Up => app.move_selection(pane, Move::Up),
        KeyCode::Down => app.move_selection(pane, Move::Down),
        KeyCode::Home => app.move_selection(pane, Move::First),
        KeyCode::End => app.move_selection(pane, Move::Last),
        KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
            edit_filter_query(app, pane, String::clear);
        }
        _ => edit_filter_query(app, pane, |query| {
            let _ = edit_text(query, key);
        }),
    }
    Effect::None
}

fn edit_filter_query(app: &mut App, pane: Pane, update: impl FnOnce(&mut String)) {
    app.update_filter(pane, |filter| {
        if let Some(filter) = filter {
            update(&mut filter.query);
        }
    });
}

fn dialog_key(app: &mut App, key: KeyEvent) -> Option<Effect> {
    match app.overlay.as_ref()? {
        Overlay::Menu(_) => Some(menu_key(app, key)),
        Overlay::Help => {
            if key.code == KeyCode::Esc {
                app.overlay = None;
            }
            Some(Effect::None)
        }
        Overlay::Confirm { .. } => Some(confirm(app, key)),
        Overlay::Form { .. } => Some(form_key(app, key)),
        Overlay::Palette(_) => Some(palette_key(app, key)),
    }
}

fn menu_key(app: &mut App, key: KeyEvent) -> Effect {
    let Some(Overlay::Menu(menu)) = &mut app.overlay else {
        return Effect::None;
    };
    let selected = menu.selection.selected();
    let movement = match key.code {
        KeyCode::Up => Move::Up,
        KeyCode::Down => Move::Down,
        KeyCode::Home => Move::First,
        KeyCode::End => Move::Last,
        KeyCode::Esc if key.kind == KeyEventKind::Press => {
            app.overlay = None;
            return Effect::None;
        }
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            return selected.map_or(Effect::None, |index| run_menu_item(app, index));
        }
        _ => return Effect::None,
    };
    menu.selection
        .select(movement.index(selected, menu.items.len()));
    Effect::None
}

fn run_menu_item(app: &mut App, index: usize) -> Effect {
    let item = match app.overlay.take() {
        Some(Overlay::Menu(menu)) => menu.items.into_iter().nth(index),
        other => {
            app.overlay = other;
            None
        }
    };
    match item.map(|item| item.command) {
        Some(menu::Command::Run(action)) => request(app, action),
        Some(menu::Command::OpenPalette) => request_shortcut(app, ':'),
        None => Effect::None,
    }
}

fn form_key(app: &mut App, key: KeyEvent) -> Effect {
    if key.code == KeyCode::Esc {
        if let Some(Overlay::Form { palette, .. }) = app.overlay.take() {
            app.overlay = Some(Overlay::Palette(palette));
        }
        return Effect::None;
    }
    let Some(Overlay::Form { form, .. }) = &mut app.overlay else {
        return Effect::None;
    };
    if key.code != KeyCode::Enter || key.kind != KeyEventKind::Press {
        form.edit(key);
        return Effect::None;
    }
    match form.submit(&app.catalog) {
        Ok(action) => request(app, action),
        Err(hint) => {
            form.hint = Some(hint);
            Effect::None
        }
    }
}

fn palette_key(app: &mut App, key: KeyEvent) -> Effect {
    if key.code == KeyCode::Esc {
        app.overlay = None;
        return Effect::None;
    }
    let Some(Overlay::Palette(palette)) = &mut app.overlay else {
        return Effect::None;
    };
    let matching = app.catalog.matching(&palette.query);
    let index = palette.selection.selected();
    match key.code {
        KeyCode::Up => palette
            .selection
            .select(Move::Up.index(index, matching.count())),
        KeyCode::Down => palette
            .selection
            .select(Move::Down.index(index, matching.count())),
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            let entry = matching.map(|(index, _)| index).nth(index.unwrap_or(0));
            if let Some(form) = entry.and_then(|index| app.make_form(index))
                && let Some(Overlay::Palette(palette)) = app.overlay.take()
            {
                app.overlay = Some(Overlay::Form { form, palette });
            }
        }
        _ => {
            if edit_text(&mut palette.query, key) {
                let found = app.catalog.matching(&palette.query).next().is_some();
                palette.selection = ListState::default().with_selected(found.then_some(0));
            }
        }
    }
    Effect::None
}

fn quit(app: &mut App) -> Effect {
    if app.output.running() {
        app.hint = Some("An action is running. Press Ctrl-C to interrupt.".into());
        Effect::None
    } else {
        Effect::Quit
    }
}

fn confirm(app: &mut App, key: KeyEvent) -> Effect {
    let Some(Overlay::Confirm { scroll, .. }) = &mut app.overlay else {
        return Effect::None;
    };
    match key.code {
        KeyCode::Up => *scroll = scroll.saturating_sub(1),
        KeyCode::Down => *scroll = scroll.saturating_add(1),
        KeyCode::Home => *scroll = 0,
        KeyCode::Char('n') | KeyCode::Esc if key.kind == KeyEventKind::Press => {
            if let Some(Overlay::Confirm {
                return_to: Some(previous),
                ..
            }) = app.overlay.take()
            {
                let (form, palette) = *previous;
                app.overlay = Some(Overlay::Form { form, palette });
            }
        }
        KeyCode::Char('y') if key.kind == KeyEventKind::Press => {
            if let Some(Overlay::Confirm { action, .. }) = app.overlay.take() {
                return dispatch(app, action);
            }
        }
        _ => {}
    }
    Effect::None
}

fn navigate(app: &mut App, key: KeyEvent) -> Effect {
    match key.code {
        KeyCode::Char('r') => return app.refresh_now(),
        KeyCode::Char('b') if key.kind == KeyEventKind::Press => return app.toggle_backups(),
        KeyCode::Char('?') if key.kind == KeyEventKind::Press => app.overlay = Some(Overlay::Help),
        KeyCode::Left | KeyCode::Char('h') if !app.show_backups => app.focus = Pane::Stacks,
        KeyCode::Right | KeyCode::Char('l') if !app.show_backups => app.focus = Pane::Services,
        KeyCode::Tab => app.cycle_focus(key.modifiers.contains(KeyModifiers::SHIFT)),
        KeyCode::BackTab => app.cycle_focus(true),
        KeyCode::Up | KeyCode::Char('k') => app.move_selection(app.focus, Move::Up),
        KeyCode::Down | KeyCode::Char('j') => app.move_selection(app.focus, Move::Down),
        KeyCode::Home | KeyCode::Char('g') => app.move_selection(app.focus, Move::First),
        KeyCode::End | KeyCode::Char('G') => app.move_selection(app.focus, Move::Last),
        KeyCode::PageUp => app.output.page(false),
        KeyCode::PageDown => app.output.page(true),
        KeyCode::Char('/') if key.kind == KeyEventKind::Press => {
            app.start_filter();
            return Effect::None;
        }
        KeyCode::Esc if key.kind == KeyEventKind::Press && app.filter.is_some() => {
            app.clear_filter();
        }
        KeyCode::Enter if key.kind == KeyEventKind::Press => return open_selected_menu(app),
        KeyCode::Char(code @ (':' | ' ' | 'c' | 'u' | 'd' | 'v' | 'i' | 'x'))
            if key.kind == KeyEventKind::Press =>
        {
            return request_shortcut(app, code);
        }
        _ => return Effect::None,
    }
    app.hint = None;
    Effect::None
}

fn action_running(app: &mut App) -> bool {
    if app.output.running() {
        app.hint = Some("Wait for the running action to finish.".into());
        return true;
    }
    false
}

fn request_shortcut(app: &mut App, code: char) -> Effect {
    if action_running(app) {
        return Effect::None;
    }
    if code == ':' {
        app.overlay = Some(Overlay::Palette(Palette {
            selection: ListState::default().with_selected(Some(0)),
            ..Palette::default()
        }));
        app.hint = None;
        return Effect::None;
    }
    let action = if app.show_backups {
        match backup_shortcut(app, code) {
            Ok(action) => action,
            Err(hint) => {
                app.hint = Some(hint.into());
                None
            }
        }
    } else {
        stack_shortcut(app, code)
    };
    action.map_or(Effect::None, |action| request(app, action))
}

fn request(app: &mut App, action: Action) -> Effect {
    app.hint = None;
    if action.confirm {
        let return_to = match app.overlay.take() {
            Some(Overlay::Form { form, palette }) => Some(Box::new((form, palette))),
            _ => None,
        };
        app.overlay = Some(Overlay::Confirm {
            action,
            scroll: 0,
            return_to,
        });
        Effect::None
    } else {
        dispatch(app, action)
    }
}

fn dispatch(app: &mut App, action: Action) -> Effect {
    app.overlay = None;
    match action.destination {
        Destination::Pane => Effect::Run(action),
        Destination::Terminal | Destination::Restart => Effect::Handoff(action),
    }
}

fn backup_shortcut(app: &App, code: char) -> Result<Option<Action>, &'static str> {
    match code {
        'c' => Ok(Some(Action::builtin("backup create", vec![], vec![]))),
        'u' => Ok(Some(Action::builtin("backup upload", vec![], vec![]))),
        'i' => selected_run_action(app, RunAction::Show).map(Some),
        'v' => selected_run_action(app, RunAction::Verify).map(Some),
        'd' => selected_run_action(app, RunAction::Download).map(Some),
        'x' => selected_run_action(app, RunAction::Remove).map(Some),
        _ => Ok(None),
    }
}

fn selected_run_action(app: &App, action: RunAction) -> Result<Action, &'static str> {
    if app.focus != Pane::Backups {
        return Err("Focus the Backups pane to choose a run.");
    }
    action.action(app.selected_backup().ok_or(SELECT_RUN)?)
}

fn stack_shortcut(app: &App, code: char) -> Option<Action> {
    let mut form = app.form_for_path(shortcut_path(app, code)?)?;
    if code == 'v' {
        let check = form.fields.iter_mut().find(|field| field.id == CHECK_ID)?;
        check.value = FieldValue::Toggle(true);
    }
    form.submit(&app.catalog).ok()
}

fn shortcut_path(app: &App, code: char) -> Option<&'static str> {
    match code {
        'v' => Some("update"),
        ' ' => {
            let directory = app.selected_service()?.directory.as_ref()?;
            Some(if directory.enabled {
                "docker disable"
            } else {
                "docker enable"
            })
        }
        'c' | 'u' | 'd' if app.focus != Pane::Output => {
            app.selected_stack()?;
            match code {
                'c' => Some("docker config"),
                'u' => Some("docker up"),
                _ => Some("docker down"),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_backup::overview::{LocalRun, LocalRunState, RemoteList, RemoteRun, ScheduleStatus};
    use holo_docker::overview::{Directory, ServiceRow};

    use crate::refresh::BackupFacts;

    const CTRL_C: KeyEvent = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

    #[test]
    fn moves_between_rows_and_panes() {
        let mut app = example();
        app.refresh(Ok(view(&["infra", "media"])));
        send(&mut app, KeyCode::Char('j'));
        assert_eq!(app.selected_stack().unwrap().name, "media");
        send(&mut app, KeyCode::Tab);
        send(&mut app, KeyCode::End);
        assert_eq!(app.services.selected(), Some(1));
        send(&mut app, KeyCode::Down);
        assert_eq!(app.services.selected(), Some(1));
        send(&mut app, KeyCode::Char('g'));
        assert_eq!(app.services.selected(), Some(0));
        send(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, Pane::Output);
        send(&mut app, KeyCode::BackTab);
        assert_eq!(app.focus, Pane::Services);
        send(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, Pane::Stacks);
    }

    #[test]
    fn preserves_selection_after_config_error_and_changed_stack_order() {
        let mut app = example();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Right);
        send(&mut app, KeyCode::Down);
        app.refresh(Err("bad configuration".into()));
        assert_eq!(app.config_error.as_deref(), Some("bad configuration"));
        assert_eq!(app.selected_stack().unwrap().name, "media");
        app.refresh(Ok(view(&["infra", "media"])));
        assert_eq!(app.config_error, None);
        assert_eq!(app.stacks.selected(), Some(1));
        assert_eq!(app.services.selected(), Some(1));
    }

    #[test]
    fn deploy_requires_y_and_can_be_cancelled() {
        let mut app = example();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('u'));
        assert_eq!(
            app.pending().map(Action::to_string).as_deref(),
            Some("holo docker up media")
        );
        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Char('n'));
        assert!(app.pending().is_none());

        send(&mut app, KeyCode::Right);
        send(&mut app, KeyCode::Char('d'));
        let effect = key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        );
        assert_eq!(
            effect,
            Effect::Run(Action::builtin("docker down", vec![], vec!["media".into()]))
        );
        assert!(app.pending().is_none());
        send(&mut app, KeyCode::Char('u'));
        send(&mut app, KeyCode::Esc);
        assert!(app.pending().is_none());
    }

    #[test]
    fn space_toggles_only_a_service_directory() {
        let mut app = example();
        let mut snapshot = view(&["media"]);
        snapshot.stacks[0].rows[0].directory = Some(Directory {
            enabled: true,
            local: false,
            template: None,
        });
        app.refresh(Ok(snapshot));
        let space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(key(&mut app, space), Effect::None);
        send(&mut app, KeyCode::Right);
        for (enabled, verb) in [(true, "disable"), (false, "enable")] {
            app.view.as_mut().unwrap().stacks[0].rows[0]
                .directory
                .as_mut()
                .unwrap()
                .enabled = enabled;
            let Effect::Run(action) = key(&mut app, space) else {
                panic!("expected a toggle action");
            };
            assert_eq!(action.args, ["docker", verb, "media/alpha"]);
        }
        send(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, space), Effect::None);
    }

    #[test]
    fn menu_lists_the_commands_and_shortcuts_of_each_row_kind() {
        let mut app = example();
        let mut snapshot = view(&["media", "offline"]);
        snapshot.stacks[1].enabled = false;
        for (row, enabled) in snapshot.stacks[0].rows.iter_mut().zip([true, false]) {
            row.directory = Some(Directory {
                enabled,
                local: false,
                template: None,
            });
        }
        snapshot.stacks[0].rows.push(ServiceRow {
            name: "helper".into(),
            directory: None,
            containers: None,
        });
        app.refresh(Ok(snapshot));

        assert_stack_menu(
            &mut app,
            0,
            ("Disable stack", None, "holo stack disable media"),
        );
        assert_stack_menu(
            &mut app,
            1,
            ("Enable stack", None, "holo stack enable offline"),
        );
        app.select_stack(Some(0));
        app.focus = Pane::Services;
        for (index, title, local) in [
            (
                0,
                "media/alpha",
                &[
                    ("Turn off", Some("Space"), "holo docker disable media/alpha"),
                    ("Edit override", None, "holo docker override media/alpha"),
                ][..],
            ),
            (
                1,
                "media/beta",
                &[
                    ("Turn on", Some("Space"), "holo docker enable media/beta"),
                    ("Edit override", None, "holo docker override media/beta"),
                ],
            ),
            (2, "media/helper", &[]),
        ] {
            app.services.select(Some(index));
            let mut expected = local.to_vec();
            expected.extend([
                ("Check stack", Some("c"), "holo docker config media"),
                ("Start stack", Some("u"), "holo docker up media"),
                ("Stop stack", Some("d"), "holo docker down media"),
            ]);
            assert_menu_items(&mut app, title, expected);
        }
    }

    type MenuItem<'a> = (&'a str, Option<&'a str>, &'a str);

    fn assert_stack_menu(app: &mut App, index: usize, toggle: MenuItem<'_>) {
        app.select_stack(Some(index));
        let name = app.selected_stack().unwrap().name.clone();
        let check = format!("holo docker config {name}");
        let up = format!("holo docker up {name}");
        let down = format!("holo docker down {name}");
        assert_menu_items(
            app,
            &name,
            vec![
                ("Check", Some("c"), &check),
                ("Start", Some("u"), &up),
                ("Stop", Some("d"), &down),
                toggle,
            ],
        );
    }

    fn assert_menu_items(app: &mut App, title: &str, expected: Vec<MenuItem<'_>>) {
        open_menu(app, Position::new(1, 2));
        assert_open_menu(app, title, expected);
    }

    fn assert_open_menu(app: &mut App, title: &str, mut expected: Vec<MenuItem<'_>>) {
        expected.push(("More commands…", Some(":"), ""));
        let Some(Overlay::Menu(menu)) = app.overlay.take() else {
            panic!("expected menu overlay");
        };
        assert_eq!(menu.title, title);
        let items: Vec<_> = menu
            .items
            .iter()
            .map(|item| {
                let command = match &item.command {
                    menu::Command::Run(action) => action.to_string(),
                    menu::Command::OpenPalette => String::new(),
                };
                (item.name, item.key, command)
            })
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(name, key, command)| (name, key, command.to_owned()))
            .collect();
        assert_eq!(items, expected);
    }

    const LOCAL: &str = "20261203T030000Z";
    const BOTH: &str = "20261202T030000Z";
    const REMOTE: &str = "20261201T030000Z";
    const PARTIAL: &str = "20261130T030000Z.partial";
    const UNREADABLE: &str = "20261129T030000Z";
    const NOT_UPLOADED: &str = "20261128T030000Z";

    fn backup_example() -> App {
        let backups = Backups::new(|| {
            let runs =
                [(BOTH, true), (REMOTE, true), (NOT_UPLOADED, false)].map(|(name, uploaded)| {
                    RemoteRun {
                        name: name.into(),
                        uploaded,
                        bytes: 1024,
                    }
                });
            Ok(Some(RemoteList {
                location: "example:backups/host".into(),
                runs: runs.into(),
            }))
        });
        let mut app = App {
            show_backups: true,
            focus: Pane::Backups,
            backups,
            ..example()
        };
        let runs = [
            (LOCAL, LocalRunState::Complete),
            (BOTH, LocalRunState::Failed(1)),
            (PARTIAL, LocalRunState::Incomplete),
            (
                UNREADABLE,
                LocalRunState::Unreadable(anyhow::anyhow!("invalid run manifest")),
            ),
        ]
        .map(|(name, state)| LocalRun {
            name: name.into(),
            state,
            apps: 1,
            bytes: 1024,
            modes: "snapshot".into(),
        });
        app.backups.refresh(
            BackupFacts {
                folder: Some("/srv/backups".into()),
                local: Ok(runs.into()),
                schedule: Ok(ScheduleStatus::Off),
            },
            None,
        );
        app.backups.request_remote();
        app.backups.wait_for_remote();
        app.pane_areas.backups = PaneArea {
            bounds: Rect::new(0, 1, 80, 16),
            content: Rect::new(1, 6, 77, 10),
            offset: 0,
            row_count: app.backups.rows.len(),
        };
        app
    }

    fn select_run(app: &mut App, name: &str) {
        let index = app
            .backups
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap();
        app.backups.selection.select(Some(index));
    }

    fn expected_action(args: &[&str], destination: Destination, confirm: bool) -> Action {
        Action {
            args: args.iter().map(|arg| (*arg).into()).collect(),
            destination,
            confirm,
            redact_from: None,
        }
    }

    #[test]
    fn create_and_upload_ask_first_from_either_pane() {
        let mut app = backup_example();
        for (name, focus) in [
            (LOCAL, Pane::Backups),
            (BOTH, Pane::Backups),
            (REMOTE, Pane::Output),
        ] {
            select_run(&mut app, name);
            app.focus = focus;
            for (code, command) in [('c', "create"), ('u', "upload")] {
                send(&mut app, KeyCode::Char(code));
                assert_eq!(
                    app.pending(),
                    Some(&expected_action(
                        &["backup", command],
                        Destination::Terminal,
                        true
                    ))
                );
                let confirmed = key(
                    &mut app,
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                );
                assert_eq!(
                    confirmed,
                    Effect::Handoff(expected_action(
                        &["backup", command],
                        Destination::Terminal,
                        true
                    ))
                );
            }
        }
    }

    #[test]
    fn verify_and_download_run_only_when_the_selected_run_applies() {
        let mut app = backup_example();
        for name in [LOCAL, BOTH] {
            select_run(&mut app, name);
            let verify = key(
                &mut app,
                KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
            );
            assert_eq!(
                verify,
                Effect::Run(expected_action(
                    &["backup", "verify", name],
                    Destination::Pane,
                    false
                ))
            );
        }
        select_run(&mut app, REMOTE);
        let download = key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(
            download,
            Effect::Handoff(expected_action(
                &["backup", "download", REMOTE],
                Destination::Terminal,
                false
            ))
        );
    }

    #[test]
    fn unavailable_run_keys_explain_why_and_run_nothing() {
        let mut app = backup_example();
        for (name, code, hint) in [
            (LOCAL, 'd', "This run is already in backup_dir."),
            (BOTH, 'd', "This run is already in backup_dir."),
            (REMOTE, 'v', "This run is not in backup_dir."),
            (PARTIAL, 'v', "This run is incomplete."),
            (UNREADABLE, 'v', "This run cannot be read."),
            (NOT_UPLOADED, 'd', "This run is not uploaded."),
        ] {
            select_run(&mut app, name);
            send(&mut app, KeyCode::Char(code));
            assert_eq!(app.hint.as_deref(), Some(hint), "{name} {code}");
            assert!(app.pending().is_none());
        }
    }

    #[test]
    fn enter_opens_the_commands_for_the_selected_run() {
        let mut app = backup_example();
        for name in [LOCAL, BOTH] {
            select_run(&mut app, name);
            send(&mut app, KeyCode::Enter);
            assert_open_menu(
                &mut app,
                name,
                vec![
                    ("Details", Some("i"), &format!("holo backup show {name}")),
                    ("Verify", Some("v"), &format!("holo backup verify {name}")),
                    (
                        "Restore dry run",
                        None,
                        &format!("holo restore --dry-run {name}"),
                    ),
                    ("Restore", None, &format!("holo restore {name}")),
                    ("Remove local", Some("x"), &format!("holo backup rm {name}")),
                ],
            );
        }
        select_run(&mut app, PARTIAL);
        send(&mut app, KeyCode::Enter);
        assert_open_menu(
            &mut app,
            PARTIAL,
            vec![(
                "Remove local",
                Some("x"),
                &format!("holo backup rm {PARTIAL}"),
            )],
        );
        select_run(&mut app, REMOTE);
        send(&mut app, KeyCode::Enter);
        assert_open_menu(
            &mut app,
            REMOTE,
            vec![(
                "Download",
                Some("d"),
                &format!("holo backup download {REMOTE}"),
            )],
        );
    }

    #[test]
    fn restore_from_the_menu_asks_first_except_for_the_dry_run() {
        let mut app = backup_example();
        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Down);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            key(&mut app, enter),
            Effect::Handoff(expected_action(
                &["restore", "--dry-run", LOCAL],
                Destination::Terminal,
                false
            ))
        );

        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Enter);
        assert_eq!(
            app.pending(),
            Some(&expected_action(
                &["restore", LOCAL],
                Destination::Terminal,
                true
            ))
        );
        let confirmed = key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        );
        assert_eq!(
            confirmed,
            Effect::Handoff(expected_action(
                &["restore", LOCAL],
                Destination::Terminal,
                true
            ))
        );
    }

    #[test]
    fn only_ctrl_c_can_interrupt_a_running_action() {
        let mut app = example();
        assert_eq!(key(&mut app, CTRL_C), Effect::Quit);
        app.output
            .start(Action::builtin("update", vec!["--check".into()], vec![]));
        send(&mut app, KeyCode::Char('q'));
        assert!(app.hint.as_deref().unwrap().contains("Ctrl-C"));
        send(&mut app, KeyCode::Char(':'));
        assert!(app.palette().is_none());
        assert!(app.hint.as_deref().unwrap().contains("Wait"));
        assert_eq!(key(&mut app, CTRL_C), Effect::Interrupt);
        assert_eq!(key(&mut app, CTRL_C), Effect::Interrupt);
    }

    #[test]
    fn ctrl_c_returns_from_form_then_closes_palette() {
        let mut app = example();
        open_command(&mut app, "env set");

        assert_eq!(key(&mut app, CTRL_C), Effect::None);
        assert!(app.form().is_none());
        assert_eq!(app.palette().unwrap().query, "env set");

        assert_eq!(key(&mut app, CTRL_C), Effect::None);
        assert!(app.palette().is_none());
    }

    #[test]
    fn ctrl_c_cancels_confirmation() {
        let mut app = example();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('u'));
        assert!(app.pending().is_some());

        assert_eq!(key(&mut app, CTRL_C), Effect::None);
        assert!(app.pending().is_none());
    }

    #[test]
    fn ctrl_c_closes_help_before_interrupting() {
        let mut app = example();
        app.output
            .start(Action::builtin("update", vec!["--check".into()], vec![]));
        send(&mut app, KeyCode::Char('?'));
        assert!(app.is_help());

        assert_eq!(key(&mut app, CTRL_C), Effect::None);
        assert!(!app.is_help());
        assert_eq!(key(&mut app, CTRL_C), Effect::Interrupt);
    }

    #[test]
    fn ctrl_c_releases_and_repeats_have_no_effect() {
        let mut app = example();
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let event = KeyEvent { kind, ..CTRL_C };
            assert_eq!(key(&mut app, event), Effect::None);
            send(&mut app, KeyCode::Char(':'));
            assert_eq!(key(&mut app, event), Effect::None);
            assert!(app.palette().is_some());
            send(&mut app, KeyCode::Esc);
        }
    }

    #[test]
    fn help_blocks_action_keys_until_escape_closes_it() {
        let mut app = example();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('?'));
        assert!(app.is_help());
        send(&mut app, KeyCode::Char('u'));
        assert!(app.pending().is_none());
        send(&mut app, KeyCode::Esc);
        assert!(!app.is_help());
        send(&mut app, KeyCode::Char('u'));
        assert!(app.pending().is_some());
    }

    #[test]
    fn cannot_confirm_when_the_terminal_hides_the_question() {
        let mut app = example();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('u'));
        app.too_small = true;
        send(&mut app, KeyCode::Char('y'));
        assert!(app.pending().is_some());
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            Effect::Quit
        );
    }

    #[test]
    fn esc_and_ctrl_c_can_dismiss_hidden_confirmations() {
        for dismiss in [KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), CTRL_C] {
            let mut app = example();
            app.refresh(Ok(view(&["media"])));
            send(&mut app, KeyCode::Char('u'));
            assert!(app.pending().is_some());
            app.too_small = true;

            assert_eq!(key(&mut app, dismiss), Effect::None);
            assert!(app.pending().is_none());
        }
    }

    #[test]
    fn terminal_action_waits_for_required_text_and_confirmation() {
        let mut app = example();
        open_command(&mut app, "RESTORE");
        send(&mut app, KeyCode::Enter);
        assert_eq!(
            app.form().unwrap().hint.as_deref(),
            Some("Enter a value for run.")
        );
        for ch in "qr?".chars() {
            send(&mut app, KeyCode::Char(ch));
        }
        send(&mut app, KeyCode::Enter);
        assert_eq!(app.pending().unwrap().to_string(), "holo restore qr?");
        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Esc);
        assert!(app.pending().is_none());
        assert!(app.form().is_some());
        send(&mut app, KeyCode::Enter);
        let effect = key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        );
        let Effect::Handoff(action) = effect else {
            panic!("expected terminal hand-off");
        };
        assert_eq!(action.args, ["restore", "qr?"]);
        assert!(app.palette().is_none());
    }

    #[test]
    fn palette_treats_printable_keys_as_text_and_esc_returns_to_previous_screen() {
        let mut app = example();
        send(&mut app, KeyCode::Char(':'));
        for ch in "qr?".chars() {
            send(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(app.palette().unwrap().query, "qr?");
        send(&mut app, KeyCode::Esc);
        open_command(&mut app, "upd");
        send(&mut app, KeyCode::Esc);
        assert_eq!(app.palette().unwrap().query, "upd");
        assert!(app.form().is_none());
        send(&mut app, KeyCode::Esc);
        assert!(app.palette().is_none());
    }

    #[test]
    fn prefill_uses_stack_or_focused_directory_without_narrowing_backups() {
        let mut app = example();
        let mut snapshot = view(&["media"]);
        snapshot.stacks[0].rows[0].directory = Some(Directory {
            enabled: true,
            local: false,
            template: None,
        });
        app.refresh(Ok(snapshot));
        for (focus, path, expected) in [
            (Pane::Stacks, "docker up", "holo docker up media"),
            (Pane::Stacks, "docker new", "holo docker new media/"),
            (Pane::Stacks, "docker override", "holo docker override"),
            (
                Pane::Services,
                "docker override",
                "holo docker override media/alpha",
            ),
            (Pane::Services, "backup create", "holo backup create"),
            (Pane::Services, "restore", "holo restore"),
        ] {
            app.focus = focus;
            open_command(&mut app, path);
            let form = app.form().unwrap();
            assert_eq!(form.preview(&app.catalog).to_string(), expected);
            send(&mut app, KeyCode::Esc);
            send(&mut app, KeyCode::Esc);
        }
    }

    fn example() -> App {
        App {
            catalog: crate::palette::tests::fixture(),
            ..App::default()
        }
    }

    fn open_command(app: &mut App, query: &str) {
        send(app, KeyCode::Char(':'));
        for ch in query.chars() {
            send(app, KeyCode::Char(ch));
        }
        send(app, KeyCode::Enter);
        assert!(app.form().is_some(), "{query}");
    }

    fn send(app: &mut App, code: KeyCode) {
        assert_eq!(
            key(app, KeyEvent::new(code, KeyModifiers::NONE)),
            Effect::None
        );
    }

    #[test]
    fn show_and_remove_backup_run_actions_follow_local_eligibility() {
        let mut app = backup_example();
        for name in [LOCAL, BOTH] {
            select_run(&mut app, name);
            assert_eq!(
                key(
                    &mut app,
                    KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)
                ),
                Effect::Run(expected_action(
                    &["backup", "show", name],
                    Destination::Pane,
                    false
                ))
            );
        }
        for name in [LOCAL, PARTIAL, UNREADABLE] {
            select_run(&mut app, name);
            send(&mut app, KeyCode::Char('x'));
            assert_eq!(
                app.pending(),
                Some(&expected_action(
                    &["backup", "rm", name],
                    Destination::Pane,
                    true
                ))
            );
            assert_eq!(
                key(
                    &mut app,
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)
                ),
                Effect::Run(expected_action(
                    &["backup", "rm", name],
                    Destination::Pane,
                    true
                ))
            );
        }
        for (name, code, hint) in [
            (REMOTE, 'i', "This run is not in backup_dir."),
            (REMOTE, 'x', "This run is not in backup_dir."),
            (PARTIAL, 'i', "This run is incomplete."),
            (UNREADABLE, 'i', "This run cannot be read."),
        ] {
            select_run(&mut app, name);
            send(&mut app, KeyCode::Char(code));
            assert_eq!(app.hint.as_deref(), Some(hint), "{name} {code}");
            assert!(app.pending().is_none());
        }
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            send(app, KeyCode::Char(ch));
        }
    }

    fn filter_example() -> App {
        let mut app = App {
            focus: Pane::Services,
            catalog: crate::palette::tests::fixture(),
            ..App::default()
        };
        app.refresh(Ok(Overview {
            docker_available: true,
            stacks: vec![
                StackOverview {
                    name: "infra".into(),
                    path: "/srv/infra".into(),
                    enabled: true,
                    issue: None,
                    rows: vec![
                        ServiceRow {
                            name: "alpha".into(),
                            directory: Some(Directory {
                                enabled: true,
                                local: false,
                                template: None,
                            }),
                            containers: None,
                        },
                        ServiceRow {
                            name: "plex".into(),
                            directory: Some(Directory {
                                enabled: true,
                                local: false,
                                template: None,
                            }),
                            containers: None,
                        },
                    ],
                },
                StackOverview {
                    name: "media".into(),
                    path: "/srv/media".into(),
                    enabled: true,
                    issue: None,
                    rows: vec![ServiceRow {
                        name: "jellyfin".into(),
                        directory: None,
                        containers: None,
                    }],
                },
            ],
        }));
        app
    }

    #[test]
    fn slash_filter_narrows_services_acts_on_match_and_restores_selection() {
        let mut app = filter_example();
        send(&mut app, KeyCode::Char('/'));
        send(&mut app, KeyCode::Char('q'));
        assert_eq!(app.filter_query(Pane::Services), Some("q"));
        assert!(app.visible_services().is_empty());
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)
            ),
            Effect::None
        );
        type_text(&mut app, "PLEX");
        send(&mut app, KeyCode::Enter);
        assert!(!app.is_editing_filter());
        assert_eq!(app.visible_services().len(), 1);
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)
            ),
            Effect::Run(expected_action(
                &["docker", "disable", "infra/plex"],
                Destination::Pane,
                false
            ))
        );
        send(&mut app, KeyCode::Esc);
        assert!(app.filter.is_none());
        assert_eq!(app.services.selected(), Some(1));
    }

    #[test]
    fn slash_filter_narrows_stacks_and_clears_on_ctrl_c() {
        let mut app = filter_example();
        app.focus = Pane::Stacks;
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "med");
        assert_eq!(app.selected_stack().map(|s| s.name.as_str()), Some("media"));
        assert_eq!(
            app.selected_row().map(|r| r.name.as_str()),
            Some("jellyfin")
        );
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            Effect::None
        );
        assert!(app.filter.is_none());
        assert_eq!(app.selected_stack().map(|s| s.name.as_str()), Some("media"));
    }

    #[test]
    fn slash_filter_narrows_backups_and_clears_on_view_switch() {
        let mut backups_app = backup_example();
        send(&mut backups_app, KeyCode::Char('/'));
        type_text(&mut backups_app, "remote");
        send(&mut backups_app, KeyCode::Enter);
        let names: Vec<_> = backups_app
            .visible_backups()
            .into_iter()
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(names, vec![REMOTE, NOT_UPLOADED]);
        send(&mut backups_app, KeyCode::Down);
        assert_eq!(
            backups_app.selected_backup().map(|r| r.name.as_str()),
            Some(NOT_UPLOADED)
        );
        // Refreshing while filtered retains the selected run inside the filtered list.
        backups_app.apply_refresh(Ok(Snapshot {
            stacks: view(&["media"]),
            backups: Some(BackupFacts {
                folder: Some("/srv/backups".into()),
                local: Ok(vec![LocalRun {
                    name: "20261204T030000Z".into(),
                    state: LocalRunState::Complete,
                    apps: 1,
                    bytes: 1024,
                    modes: "snapshot".into(),
                }]),
                schedule: Ok(ScheduleStatus::Off),
            }),
        }));
        assert_eq!(
            backups_app.selected_backup().map(|r| r.name.as_str()),
            Some(NOT_UPLOADED)
        );
        assert_eq!(
            key(
                &mut backups_app,
                KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)
            ),
            Effect::BackupsToggled
        );
        assert!(backups_app.filter.is_none());
    }

    #[test]
    fn slash_filter_edge_cases_stack_change_output_pane_and_running_ctrl_c() {
        let mut app = filter_example();
        // Changing the selected stack clears an active Services filter.
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "plex");
        send(&mut app, KeyCode::Enter);
        assert_eq!(app.filter_query(Pane::Services), Some("plex"));
        app.focus = Pane::Stacks;
        send(&mut app, KeyCode::Down);
        assert!(app.filter.is_none());
        assert_eq!(app.selected_stack().map(|s| s.name.as_str()), Some("media"));

        // Pressing `/` in the Output pane does nothing.
        app.focus = Pane::Output;
        send(&mut app, KeyCode::Char('/'));
        assert!(app.filter.is_none());

        // Ctrl-C while editing a filter does not interrupt a running command.
        app.focus = Pane::Services;
        app.output.start(expected_action(
            &["docker", "up", "media"],
            Destination::Pane,
            false,
        ));
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "jel");
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            Effect::None
        );
        assert!(app.filter.is_none());
        assert!(app.output.running());
    }

    #[test]
    fn refresh_clears_services_filter_only_when_selected_stack_changes() {
        let mut app = filter_example();
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "plex");
        send(&mut app, KeyCode::Enter);
        assert_eq!(
            (
                app.selected_stack().map(|s| s.name.as_str()),
                app.selected_row().map(|r| r.name.as_str())
            ),
            (Some("infra"), Some("plex"))
        );

        // Refresh where the same stack survives preserves the Services filter.
        app.refresh(Ok(filter_example().view.expect("overview")));
        assert_eq!(
            (
                app.filter_query(Pane::Services),
                app.selected_stack().map(|s| s.name.as_str()),
                app.selected_row().map(|r| r.name.as_str())
            ),
            (Some("plex"), Some("infra"), Some("plex"))
        );

        // Refresh where `infra` disappears switches to `media` and clears the Services filter.
        let mut only_media = filter_example().view.expect("overview");
        only_media.stacks.retain(|stack| stack.name != "infra");
        app.refresh(Ok(only_media));
        assert_eq!(
            (
                app.filter.is_none(),
                app.selected_stack().map(|s| s.name.as_str()),
                app.visible_services().len(),
                app.selected_row().map(|r| r.name.as_str())
            ),
            (true, Some("media"), 1, Some("jellyfin"))
        );
    }

    #[test]
    fn stacks_filter_updates_keep_selected_service_when_stack_survives() {
        fn selected(app: &App) -> (Option<&str>, Option<&str>) {
            (
                app.selected_stack().map(|s| s.name.as_str()),
                app.selected_row().map(|r| r.name.as_str()),
            )
        }

        let mut app = filter_example();
        let mut overview = filter_example().view.expect("overview");
        overview.stacks[1].rows.insert(
            0,
            ServiceRow {
                name: "plex".into(),
                directory: None,
                containers: None,
            },
        );
        app.refresh(Ok(overview));
        app.focus = Pane::Stacks;
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "med");
        send(&mut app, KeyCode::Enter);
        app.focus = Pane::Services;
        send(&mut app, KeyCode::Down);
        assert_eq!(selected(&app), (Some("media"), Some("jellyfin")));

        // Clearing the Stacks filter keeps `media/jellyfin` selected.
        send(&mut app, KeyCode::Esc);
        assert!(app.filter.is_none());
        assert_eq!(selected(&app), (Some("media"), Some("jellyfin")));

        // Narrowing then clearing the Stacks query via Ctrl-U also keeps `media/jellyfin`.
        app.focus = Pane::Stacks;
        send(&mut app, KeyCode::Char('/'));
        type_text(&mut app, "med");
        assert_eq!(selected(&app), (Some("media"), Some("jellyfin")));
        key(
            &mut app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert_eq!(selected(&app), (Some("media"), Some("jellyfin")));
    }

    #[test]
    fn palette_ctrl_u_clears_query_and_unhandled_keys_preserve_selection() {
        let mut app = App {
            catalog: crate::palette::tests::fixture(),
            ..App::default()
        };
        send(&mut app, KeyCode::Char(':'));
        type_text(&mut app, "docker");
        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Down);
        let selected_before = app.palette().unwrap().selection.selected();
        assert_eq!(selected_before, Some(2));

        // Unhandled navigation/function keys leave query and selection untouched.
        for code in [KeyCode::Left, KeyCode::Right, KeyCode::Home, KeyCode::F(1)] {
            send(&mut app, code);
            assert_eq!(app.palette().unwrap().selection.selected(), selected_before);
            assert_eq!(app.palette().unwrap().query, "docker");
        }

        // Ctrl-U clears the palette filter and resets selection to the top match.
        key(
            &mut app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.palette().unwrap().query, "");
        assert_eq!(app.palette().unwrap().selection.selected(), Some(0));

        // Backspace on an empty query does not reset a moved selection.
        send(&mut app, KeyCode::Down);
        assert_eq!(app.palette().unwrap().selection.selected(), Some(1));
        send(&mut app, KeyCode::Backspace);
        assert_eq!(app.palette().unwrap().selection.selected(), Some(1));
    }

    fn view(names: &[&str]) -> Overview {
        Overview {
            docker_available: true,
            stacks: names
                .iter()
                .map(|name| StackOverview {
                    name: (*name).into(),
                    path: format!("/srv/{name}").into(),
                    enabled: true,
                    issue: None,
                    rows: ["alpha", "beta"]
                        .map(|name| ServiceRow {
                            name: name.into(),
                            directory: None,
                            containers: None,
                        })
                        .into(),
                })
                .collect(),
        }
    }
}
