//! Keyboard and mouse event routing for panes, filters, menus, and dialogs.

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;
use ratatui::widgets::ListState;

use crate::app::{App, Effect, Move, Overlay, Pane, SELECT_RUN};
use crate::form::edit_text;
use crate::menu::{self, Menu};
use crate::shortcuts::{action_running, dispatch, request, request_shortcut};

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
        Pane::Backups => app
            .selected_backup()
            .map(|row| Menu::for_run(row, anchor, |remote| app.backups.target_for_run(remote))),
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

const DISALLOWED_MODIFIERS: KeyModifiers = KeyModifiers::CONTROL
    .union(KeyModifiers::ALT)
    .union(KeyModifiers::SUPER);

fn accepts_key(app: &App, key: KeyEvent) -> bool {
    !key.modifiers.intersects(DISALLOWED_MODIFIERS)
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
        KeyCode::Char(code @ (':' | ' ' | 'c' | 'u' | 'd' | 'p' | 'v' | 'i' | 'x'))
            if key.kind == KeyEventKind::Press =>
        {
            return request_shortcut(app, code);
        }
        _ => return Effect::None,
    }
    app.hint = None;
    Effect::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_backup::overview::{LocalRun, LocalRunState, RemoteList, RemoteRun, ScheduleStatus};
    use holo_docker::overview::{Directory, Overview, ServiceRow, StackOverview};
    use ratatui::layout::Rect;

    use crate::action::{Action, BackupTarget, Destination};
    use crate::app::PaneArea;
    use crate::backups::Backups;
    use crate::refresh::{BackupFacts, Snapshot};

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
    const INCOMPLETE_LOCAL: &str = "20261130T030000Z";
    const UNREADABLE: &str = "20261129T030000Z";
    const INCOMPLETE_REMOTE: &str = "20261128T030000Z";

    fn backup_example() -> App {
        let backups = Backups::new(|| {
            let runs = [
                (BOTH, LocalRunState::Failed(1)),
                (REMOTE, LocalRunState::Complete),
                (INCOMPLETE_REMOTE, LocalRunState::Incomplete),
            ]
            .map(|(name, state)| RemoteRun {
                name: name.into(),
                state,
                apps: 2,
                bytes: 1024,
            });
            Ok(Some(RemoteList {
                location: "example:backups/host/repo".into(),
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
            (INCOMPLETE_LOCAL, LocalRunState::Incomplete),
            (
                UNREADABLE,
                LocalRunState::Unreadable("invalid run metadata".into()),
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
                local_enabled: true,
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
                remote_location: Some("example:backups/host/repo".into()),
                local: Ok(runs.into()),
                schedule: Ok(ScheduleStatus::Off),
            },
            None,
            true,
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
            backup_target: None,
        }
    }

    fn expected_run_action(args: &[&str], destination: Destination, confirm: bool) -> Action {
        let target = if args.contains(&"--remote") {
            BackupTarget::Remote(Some("example:backups/host/repo".into()))
        } else {
            BackupTarget::Local {
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
            }
        };
        expected_action(args, destination, confirm).with_backup_target(target)
    }

    #[test]
    fn create_upload_and_prune_ask_first_and_prune_defers_repo_selection_to_cli() {
        let mut app = backup_example();
        for (name, focus) in [
            (LOCAL, Pane::Backups),
            (BOTH, Pane::Backups),
            (REMOTE, Pane::Output),
        ] {
            select_run(&mut app, name);
            app.focus = focus;
            for (code, command) in [('c', "create"), ('u', "upload"), ('p', "prune")] {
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
        // Even when cached facts still report `local_enabled = false`, `p`
        // omits `--remote` so `holo backup prune` resolves the active repo from
        // current configuration.
        app.backups.facts.as_mut().unwrap().local_enabled = false;
        send(&mut app, KeyCode::Char('p'));
        assert_eq!(
            app.pending(),
            Some(&expected_action(
                &["backup", "prune"],
                Destination::Terminal,
                true
            ))
        );
    }

    #[test]
    fn verify_targets_active_repo_for_local_and_remote_runs() {
        let mut app = backup_example();
        for (name, expected_args) in [
            (LOCAL, &["backup", "verify"][..]),
            (BOTH, &["backup", "verify"][..]),
            (REMOTE, &["backup", "verify", "--remote"][..]),
        ] {
            select_run(&mut app, name);
            let verify = key(
                &mut app,
                KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
            );
            assert_eq!(
                verify,
                Effect::Run(expected_run_action(expected_args, Destination::Pane, false))
            );
        }
        // `d` no longer runs `backup download` in the Backups view.
        select_run(&mut app, REMOTE);
        send(&mut app, KeyCode::Char('d'));
        assert!(app.pending().is_none());
    }

    #[test]
    fn unavailable_run_keys_explain_why_and_run_nothing() {
        let mut app = backup_example();
        for (name, code, hint) in [
            (INCOMPLETE_LOCAL, 'i', "This run is incomplete."),
            (INCOMPLETE_LOCAL, 'v', "This run is incomplete."),
            (INCOMPLETE_REMOTE, 'i', "This run is incomplete."),
            (INCOMPLETE_REMOTE, 'v', "This run is incomplete."),
            (UNREADABLE, 'i', "This run cannot be read."),
            (UNREADABLE, 'v', "This run cannot be read."),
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
                    ("Verify", Some("v"), "holo backup verify"),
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
        select_run(&mut app, INCOMPLETE_LOCAL);
        send(&mut app, KeyCode::Enter);
        assert_open_menu(
            &mut app,
            INCOMPLETE_LOCAL,
            vec![(
                "Remove local",
                Some("x"),
                &format!("holo backup rm {INCOMPLETE_LOCAL}"),
            )],
        );
        select_run(&mut app, REMOTE);
        send(&mut app, KeyCode::Enter);
        assert_open_menu(
            &mut app,
            REMOTE,
            vec![
                (
                    "Details",
                    Some("i"),
                    &format!("holo backup show --remote {REMOTE}"),
                ),
                ("Verify", Some("v"), "holo backup verify --remote"),
                (
                    "Restore dry run",
                    None,
                    &format!("holo restore --remote --dry-run {REMOTE}"),
                ),
                ("Restore", None, &format!("holo restore --remote {REMOTE}")),
                (
                    "Remove remote",
                    Some("x"),
                    &format!("holo backup rm --remote {REMOTE}"),
                ),
            ],
        );
        select_run(&mut app, INCOMPLETE_REMOTE);
        send(&mut app, KeyCode::Enter);
        assert_open_menu(
            &mut app,
            INCOMPLETE_REMOTE,
            vec![(
                "Remove remote",
                Some("x"),
                &format!("holo backup rm --remote {INCOMPLETE_REMOTE}"),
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
            Effect::Handoff(expected_run_action(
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
            Some(&expected_run_action(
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
            Effect::Handoff(expected_run_action(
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
    fn show_and_remove_backup_run_actions_support_local_and_remote_runs() {
        let mut app = backup_example();
        for (name, expected_args) in [
            (LOCAL, vec!["backup", "show", LOCAL]),
            (BOTH, vec!["backup", "show", BOTH]),
            (REMOTE, vec!["backup", "show", "--remote", REMOTE]),
        ] {
            select_run(&mut app, name);
            assert_eq!(
                key(
                    &mut app,
                    KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)
                ),
                Effect::Run(expected_run_action(
                    &expected_args,
                    Destination::Pane,
                    false
                ))
            );
        }
        for (name, expected_args) in [
            (LOCAL, vec!["backup", "rm", LOCAL]),
            (INCOMPLETE_LOCAL, vec!["backup", "rm", INCOMPLETE_LOCAL]),
            (UNREADABLE, vec!["backup", "rm", UNREADABLE]),
            (REMOTE, vec!["backup", "rm", "--remote", REMOTE]),
            (
                INCOMPLETE_REMOTE,
                vec!["backup", "rm", "--remote", INCOMPLETE_REMOTE],
            ),
        ] {
            select_run(&mut app, name);
            send(&mut app, KeyCode::Char('x'));
            assert_eq!(
                app.pending(),
                Some(&expected_run_action(
                    &expected_args,
                    Destination::Pane,
                    true
                ))
            );
            assert_eq!(
                key(
                    &mut app,
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)
                ),
                Effect::Run(expected_run_action(&expected_args, Destination::Pane, true))
            );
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
        assert_eq!(names, vec![REMOTE, INCOMPLETE_REMOTE]);
        send(&mut backups_app, KeyCode::Down);
        assert_eq!(
            backups_app.selected_backup().map(|r| r.name.as_str()),
            Some(INCOMPLETE_REMOTE)
        );
        // Refreshing while filtered retains the selected run inside the filtered list.
        backups_app.apply_refresh(Ok(Snapshot {
            stacks: view(&["media"]),
            backups: Some(BackupFacts {
                local_enabled: true,
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
                remote_location: Some("example:backups/host/repo".into()),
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
            Some(INCOMPLETE_REMOTE)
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

    #[test]
    fn repository_change_invalidates_pending_backup_confirmation_and_menu() {
        let mut app = backup_example();
        select_run(&mut app, REMOTE);
        send(&mut app, KeyCode::Char('x'));
        assert!(matches!(app.overlay, Some(Overlay::Confirm { .. })));

        // Changing backup_remote invalidates the open removal confirmation so
        // pressing `y` cannot delete a matching timestamp from the new remote.
        let changed = Snapshot {
            stacks: view(&["infra"]),
            backups: Some(BackupFacts {
                local_enabled: true,
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
                remote_location: Some("other:backups/host/repo".into()),
                local: Ok(Vec::new()),
                schedule: Ok(ScheduleStatus::Off),
            }),
        };
        app.apply_refresh(Ok(changed));
        assert!(app.overlay.is_none());
        assert_eq!(
            app.hint.as_deref(),
            Some("Backup repository changed; action cancelled.")
        );
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)
            ),
            Effect::None
        );

        // Same protection for an open run menu when local retention disables.
        let mut app2 = backup_example();
        select_run(&mut app2, LOCAL);
        send(&mut app2, KeyCode::Enter);
        assert!(matches!(app2.overlay, Some(Overlay::Menu(_))));
        let disabled_local = Snapshot {
            stacks: view(&["infra"]),
            backups: Some(BackupFacts {
                local_enabled: false,
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
                remote_location: Some("example:backups/host/repo".into()),
                local: Ok(Vec::new()),
                schedule: Ok(ScheduleStatus::Off),
            }),
        };
        app2.apply_refresh(Ok(disabled_local));
        assert!(app2.overlay.is_none());
    }

    #[test]
    fn remote_change_before_first_local_facts_invalidates_pending_confirmation() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let backups = Backups::new(move || {
            let loc = if counter.fetch_add(1, Ordering::Relaxed) == 0 {
                "remote-a:backups/host/repo"
            } else {
                "remote-b:backups/host/repo"
            };
            Ok(Some(RemoteList {
                location: loc.into(),
                runs: vec![RemoteRun {
                    name: REMOTE.into(),
                    state: LocalRunState::Complete,
                    apps: 1,
                    bytes: 1024,
                }],
            }))
        });
        let mut app = App {
            show_backups: true,
            focus: Pane::Backups,
            backups,
            ..example()
        };
        assert!(app.backups.facts.is_none());
        app.backups.request_remote();
        app.backups.wait_for_remote();

        // Start a refresh that will return remote-b, then open `x` confirmation
        // against remote-a before remote-b finishes arriving.
        app.backups.request_remote();
        select_run(&mut app, REMOTE);
        send(&mut app, KeyCode::Char('x'));
        assert!(matches!(app.overlay, Some(Overlay::Confirm { .. })));

        let deadline = Instant::now() + Duration::from_secs(5);
        while app.backups.listing() {
            assert!(Instant::now() < deadline, "remote listing timed out");
            app.poll_remote();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            app.overlay.is_none(),
            "stale confirmation for remote-a must close once remote-b listing completes"
        );
        assert_eq!(app.hint.as_deref(), Some(crate::app::REPO_CHANGED));
    }

    #[test]
    fn accepts_key_rejects_disallowed_modifiers_except_ctrl_u_while_editing() {
        let mut app = example();
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SUPER,
        ] {
            assert!(!accepts_key(
                &app,
                KeyEvent::new(KeyCode::Char('x'), modifiers)
            ));
        }
        assert!(!accepts_key(
            &app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ));
        app.start_filter();
        assert!(accepts_key(
            &app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ));
        assert!(!accepts_key(
            &app,
            KeyEvent::new(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )
        ));
    }

    #[test]
    fn mouse_scroll_keeps_filter_scrolls_dialogs_and_empty_backup_menu_hints() {
        let mut app = example();
        app.refresh(Ok(view(&["infra", "media"])));
        app.start_filter();
        mouse(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(app.is_editing_filter());

        app.clear_filter();
        app.overlay = Some(Overlay::Confirm {
            action: Action::plugin(vec!["a".into()]),
            scroll: 2,
            return_to: None,
        });
        mouse(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(app.confirmation_scroll(), Some(1));

        app.overlay = None;
        app.show_backups = true;
        app.focus = Pane::Backups;
        send(&mut app, KeyCode::Enter);
        assert_eq!(app.hint.as_deref(), Some(SELECT_RUN));
    }

    fn repeat_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat)
    }

    #[test]
    fn filter_key_handles_ctrl_u_and_repeat_guards() {
        let mut app = example();
        app.refresh(Ok(view(&["alpha", "beta", "gamma"])));
        app.start_filter();
        send(&mut app, KeyCode::Char('a'));
        send(&mut app, KeyCode::Char('u'));
        assert_eq!(app.filter_query(Pane::Stacks), Some("au"));

        key(&mut app, repeat_key(KeyCode::Esc));
        key(&mut app, repeat_key(KeyCode::Enter));
        assert!(app.is_editing_filter());

        key(
            &mut app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.filter_query(Pane::Stacks), None);

        send(&mut app, KeyCode::Char('a'));
        send(&mut app, KeyCode::Enter);
        assert!(!app.is_editing_filter());
        app.start_filter();
        send(&mut app, KeyCode::Esc);
        assert!(app.filter.is_none());
    }

    #[test]
    fn filter_key_navigates_rows_while_editing() {
        let mut app = example();
        app.refresh(Ok(view(&["alpha", "beta", "gamma"])));
        app.start_filter();
        for (code, expected) in [
            (KeyCode::Down, "beta"),
            (KeyCode::End, "gamma"),
            (KeyCode::Up, "beta"),
            (KeyCode::Home, "alpha"),
        ] {
            send(&mut app, code);
            assert_eq!(app.selected_stack().unwrap().name, expected);
        }
    }

    #[test]
    fn menu_and_palette_keys_handle_up_and_repeat_guards() {
        let mut app = example();
        app.refresh(Ok(view(&["alpha", "beta"])));
        app.pane_areas.stacks = PaneArea {
            bounds: Rect::new(0, 0, 20, 6),
            content: Rect::new(1, 1, 18, 4),
            offset: 0,
            row_count: 2,
        };

        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Down);
        assert_eq!(app.menu().unwrap().selection.selected(), Some(1));
        send(&mut app, KeyCode::Up);
        assert_eq!(app.menu().unwrap().selection.selected(), Some(0));
        key(&mut app, repeat_key(KeyCode::Esc));
        key(&mut app, repeat_key(KeyCode::Enter));
        assert!(app.menu().is_some());
        send(&mut app, KeyCode::Esc);

        send(&mut app, KeyCode::Char(':'));
        send(&mut app, KeyCode::Down);
        assert_eq!(app.palette().unwrap().selection.selected(), Some(1));
        send(&mut app, KeyCode::Up);
        assert_eq!(app.palette().unwrap().selection.selected(), Some(0));
        key(&mut app, repeat_key(KeyCode::Enter));
        assert!(app.palette().is_some());
    }

    #[test]
    fn confirm_key_handles_up_home_and_repeat_guards() {
        let mut app = example();
        app.overlay = Some(Overlay::Confirm {
            action: Action::plugin(vec!["x".into()]),
            scroll: 3,
            return_to: None,
        });
        send(&mut app, KeyCode::Up);
        assert_eq!(app.confirmation_scroll(), Some(2));
        send(&mut app, KeyCode::Home);
        assert_eq!(app.confirmation_scroll(), Some(0));
        key(&mut app, repeat_key(KeyCode::Char('n')));
        key(&mut app, repeat_key(KeyCode::Char('y')));
        assert!(app.pending().is_some());
    }

    #[test]
    fn navigate_handles_up_paging_repeat_guards_and_backups_focus() {
        let mut app = example();
        app.refresh(Ok(view(&["alpha", "beta"])));
        for i in 0..10 {
            app.output.push(&format!("out {i}"));
        }
        let _ = app.output.visible(2).count();

        send(&mut app, KeyCode::Down);
        send(&mut app, KeyCode::Up);
        assert_eq!(app.selected_stack().unwrap().name, "alpha");
        send(&mut app, KeyCode::PageUp);
        assert_eq!(
            app.output.visible(2).collect::<Vec<_>>(),
            ["out 6", "out 7"]
        );
        send(&mut app, KeyCode::PageDown);
        assert_eq!(
            app.output.visible(2).collect::<Vec<_>>(),
            ["out 8", "out 9"]
        );

        app.hint = Some("keep".into());
        send(&mut app, KeyCode::Esc);
        assert_eq!(app.hint.as_deref(), Some("keep"));

        app.pane_areas.stacks = PaneArea {
            bounds: Rect::new(0, 0, 20, 6),
            content: Rect::new(1, 1, 18, 4),
            offset: 0,
            row_count: 2,
        };
        for code in [
            KeyCode::Char('b'),
            KeyCode::Char('?'),
            KeyCode::Char('/'),
            KeyCode::Enter,
            KeyCode::Char(':'),
        ] {
            key(&mut app, repeat_key(code));
        }
        assert!(!app.show_backups && app.overlay.is_none() && app.filter.is_none());

        app.show_backups = true;
        app.focus = Pane::Backups;
        send(&mut app, KeyCode::Left);
        send(&mut app, KeyCode::Right);
        assert_eq!(app.focus, Pane::Backups);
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
