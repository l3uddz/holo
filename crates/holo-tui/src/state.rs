use std::time::Instant;

use holo_docker::overview::{Overview, ServiceRow, StackOverview};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::{ListState, TableState};

use crate::action::{Action, CHECK_ID, Destination};
use crate::backups::Backups;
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

#[derive(Default)]
pub(crate) struct App {
    pub(crate) catalog: Catalog,
    pub(crate) overlay: Option<Overlay>,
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
                    self.backups.refresh(facts);
                }
            }
            Err(err) => self.refresh(Err(err)),
        }
    }

    pub(crate) fn refresh(&mut self, view: Result<Overview, String>) {
        match view {
            Ok(view) => self.replace_view(view),
            Err(err) => self.config_error = Some(err),
        }
    }

    fn toggle_backups(&mut self) -> Effect {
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
        let selected_stack = self.selected_stack();
        let previous_name = selected_stack.map(|stack| stack.name.as_str());
        let found =
            previous_name.and_then(|name| view.stacks.iter().position(|stack| stack.name == name));
        let stack_index = found.or_else(|| clamp(self.stacks.selected(), view.stacks.len()));
        let service_index = stack_index
            .and_then(|index| view.stacks.get(index))
            .and_then(|stack| self.retain_service(found.and(selected_stack), stack));
        self.stacks.select(stack_index);
        self.services.select(service_index);
        self.view = Some(view);
        self.config_error = None;
    }

    fn retain_service(
        &self,
        previous: Option<&StackOverview>,
        next: &StackOverview,
    ) -> Option<usize> {
        let old_index = previous.and(self.services.selected());
        let old_name = old_index
            .and_then(|index| previous?.rows.get(index))
            .map(|row| &row.name);
        old_name
            .and_then(|name| next.rows.iter().position(|row| row.name == *name))
            .or_else(|| clamp(old_index, next.rows.len()))
    }

    fn selected_stack(&self) -> Option<&StackOverview> {
        self.view.as_ref()?.stacks.get(self.stacks.selected()?)
    }

    fn selected_service(&self) -> Option<&ServiceRow> {
        if self.focus != Pane::Services {
            return None;
        }
        self.selected_row().filter(|row| row.directory.is_some())
    }

    fn selected_row(&self) -> Option<&ServiceRow> {
        self.selected_stack()?.rows.get(self.services.selected()?)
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
            self.stacks.select(next);
            self.services = TableState::new().with_selected(clamp(
                None,
                self.selected_stack().map_or(0, |stack| stack.rows.len()),
            ));
        }
    }

    fn move_selection(&mut self, pane: Pane, movement: Move) {
        match pane {
            Pane::Stacks => {
                let len = self.view.as_ref().map_or(0, |view| view.stacks.len());
                let next = movement.index(self.stacks.selected(), len);
                self.select_stack(next);
            }
            Pane::Services => {
                let len = self.selected_stack().map_or(0, |stack| stack.rows.len());
                self.services
                    .select(movement.index(self.services.selected(), len));
            }
            Pane::Backups => self
                .backups
                .selection
                .select(movement.index(self.backups.selection.selected(), self.backups.rows.len())),
            Pane::Output => match movement {
                Move::Up => self.output.scroll(-1),
                Move::Down => self.output.scroll(1),
                Move::First => self.output.first(),
                Move::Last => self.output.follow(),
            },
        }
    }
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
        Pane::Backups if app.backups.selected().is_none() => {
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
        Pane::Backups => app.backups.selected().map(|row| Menu::for_run(row, anchor)),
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
    dialog_key(app, key).unwrap_or_else(|| navigate(app, key))
}

fn ctrl_c(app: &mut App, kind: KeyEventKind) -> Effect {
    if kind != KeyEventKind::Press {
        return Effect::None;
    }
    if let Some(effect) = dialog_key(app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)) {
        return effect;
    }
    if app.output.running() {
        Effect::Interrupt
    } else {
        Effect::Quit
    }
}

const fn editing(app: &App) -> bool {
    !app.too_small
        && matches!(
            app.overlay,
            Some(Overlay::Palette(_) | Overlay::Form { .. })
        )
}

fn accepts_key(app: &App, key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        || (key.code == KeyCode::Char('u')
            && key.modifiers == KeyModifiers::CONTROL
            && !app.too_small
            && matches!(app.overlay, Some(Overlay::Form { .. })))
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
            edit_text(&mut palette.query, key);
            let found = app.catalog.matching(&palette.query).next().is_some();
            palette.selection = ListState::default().with_selected(found.then_some(0));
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
        KeyCode::Enter if key.kind == KeyEventKind::Press => return open_selected_menu(app),
        KeyCode::Char(code @ (':' | ' ' | 'c' | 'u' | 'd' | 'v'))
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
        'v' => selected_run_action(app, RunAction::Verify).map(Some),
        'd' => selected_run_action(app, RunAction::Download).map(Some),
        _ => Ok(None),
    }
}

fn selected_run_action(app: &App, action: RunAction) -> Result<Action, &'static str> {
    if app.focus != Pane::Backups {
        return Err("Focus the Backups pane to choose a run.");
    }
    action.action(app.backups.selected().ok_or(SELECT_RUN)?)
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
        app.backups.refresh(BackupFacts {
            folder: Some("/srv/backups".into()),
            local: Ok(runs.into()),
            schedule: Ok(ScheduleStatus::Off),
        });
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
                    ("Verify", Some("v"), &format!("holo backup verify {name}")),
                    (
                        "Restore dry run",
                        None,
                        &format!("holo restore --dry-run {name}"),
                    ),
                    ("Restore", None, &format!("holo restore {name}")),
                ],
            );
        }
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
