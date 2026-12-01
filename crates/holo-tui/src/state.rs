use holo_docker::overview::{Overview, StackOverview};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::{ListState, TableState};

use crate::action::{Action, StackCommand};
use crate::output::Output;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum Pane {
    #[default]
    Stacks,
    Services,
    Output,
}

impl Pane {
    fn cycle(&self, backwards: bool) -> Self {
        match (self, backwards) {
            (Self::Stacks, false) | (Self::Output, true) => Self::Services,
            (Self::Services, false) | (Self::Stacks, true) => Self::Output,
            (Self::Output, false) | (Self::Services, true) => Self::Stacks,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    None,
    Quit,
    Refresh,
    Run(Action),
    Interrupt,
}

#[derive(Default)]
pub(crate) struct App {
    pub(crate) view: Option<Overview>,
    pub(crate) config_error: Option<String>,
    pub(crate) focus: Pane,
    pub(crate) stacks: ListState,
    pub(crate) services: TableState,
    pub(crate) output: Output,
    pub(crate) pending: Option<Action>,
    pub(crate) help: bool,
    pub(crate) too_small: bool,
    pub(crate) hint: Option<String>,
}

impl App {
    pub(crate) fn refresh(&mut self, view: Result<Overview, String>) {
        match view {
            Ok(view) => self.replace_view(view),
            Err(err) => self.config_error = Some(err),
        }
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

    fn move_selection(&mut self, movement: Move) {
        match self.focus {
            Pane::Stacks => {
                let len = self.view.as_ref().map_or(0, |view| view.stacks.len());
                let next = movement.index(self.stacks.selected(), len);
                if next != self.stacks.selected() {
                    self.stacks.select(next);
                    self.services = TableState::new().with_selected(clamp(
                        None,
                        self.selected_stack().map_or(0, |stack| stack.rows.len()),
                    ));
                }
            }
            Pane::Services => {
                let len = self.selected_stack().map_or(0, |stack| stack.rows.len());
                self.services
                    .select(movement.index(self.services.selected(), len));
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

fn clamp(index: Option<usize>, len: usize) -> Option<usize> {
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

pub(crate) fn key(app: &mut App, key: KeyEvent) -> Effect {
    if key.kind == KeyEventKind::Release {
        return Effect::None;
    }
    if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
        return if key.kind != KeyEventKind::Press {
            Effect::None
        } else if app.output.running() {
            Effect::Interrupt
        } else {
            Effect::Quit
        };
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        return Effect::None;
    }
    if key.kind == KeyEventKind::Press && key.code == KeyCode::Char('q') {
        return quit(app);
    }
    if app.too_small {
        return Effect::None;
    }
    if app.help {
        if key.code == KeyCode::Esc {
            app.help = false;
        }
        return Effect::None;
    }
    if app.pending.is_some() {
        return confirm(app, key);
    }
    navigate(app, key)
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
    if key.kind == KeyEventKind::Press {
        match key.code {
            KeyCode::Char('y') => return app.pending.take().map_or(Effect::None, Effect::Run),
            KeyCode::Char('n') | KeyCode::Esc => app.pending = None,
            _ => {}
        }
    }
    Effect::None
}

fn navigate(app: &mut App, key: KeyEvent) -> Effect {
    match key.code {
        KeyCode::Char('r') => return Effect::Refresh,
        KeyCode::Char('?') if key.kind == KeyEventKind::Press => app.help = true,
        KeyCode::Left | KeyCode::Char('h') => app.focus = Pane::Stacks,
        KeyCode::Right | KeyCode::Char('l') => app.focus = Pane::Services,
        KeyCode::Tab => app.focus = app.focus.cycle(key.modifiers.contains(KeyModifiers::SHIFT)),
        KeyCode::BackTab => app.focus = app.focus.cycle(true),
        KeyCode::Up | KeyCode::Char('k') => app.move_selection(Move::Up),
        KeyCode::Down | KeyCode::Char('j') => app.move_selection(Move::Down),
        KeyCode::Home | KeyCode::Char('g') => app.move_selection(Move::First),
        KeyCode::End | KeyCode::Char('G') => app.move_selection(Move::Last),
        KeyCode::PageUp => app.output.page(false),
        KeyCode::PageDown => app.output.page(true),
        KeyCode::Char(code @ (' ' | 'c' | 'u' | 'd' | 'v')) if key.kind == KeyEventKind::Press => {
            return request_action(app, code);
        }
        _ => return Effect::None,
    }
    app.hint = None;
    Effect::None
}

fn request_action(app: &mut App, code: char) -> Effect {
    if app.output.running() {
        app.hint = Some("Wait for the running action to finish.".into());
        return Effect::None;
    }
    let Some(action) = action_for(app, code) else {
        return Effect::None;
    };
    app.hint = None;
    if action.needs_confirmation() {
        app.pending = Some(action);
        Effect::None
    } else {
        Effect::Run(action)
    }
}

fn action_for(app: &App, code: char) -> Option<Action> {
    if code == 'v' {
        return Some(Action::Updates);
    }
    if app.focus == Pane::Output {
        return None;
    }
    let stack = app.selected_stack()?;
    let command = match code {
        'c' => StackCommand::Config,
        'u' => StackCommand::Up,
        'd' => StackCommand::Down,
        ' ' if app.focus == Pane::Services => {
            let row = stack.rows.get(app.services.selected()?)?;
            return Some(Action::Toggle {
                address: format!("{}/{}", stack.name, row.name),
                enabled: !row.directory.as_ref()?.enabled,
            });
        }
        _ => return None,
    };
    Some(Action::Stack {
        name: stack.name.clone(),
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_docker::overview::{Directory, ServiceRow};

    #[test]
    fn moves_between_rows_and_panes() {
        let mut app = App::default();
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
        let mut app = App::default();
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
        let mut app = App::default();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('u'));
        assert_eq!(
            app.pending.as_ref().map(Action::to_string).as_deref(),
            Some("holo docker up media")
        );
        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::Char('n'));
        assert!(app.pending.is_none());

        send(&mut app, KeyCode::Right);
        send(&mut app, KeyCode::Char('d'));
        let effect = key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        );
        assert_eq!(
            effect,
            Effect::Run(Action::Stack {
                name: "media".into(),
                command: StackCommand::Down
            })
        );
        assert!(app.pending.is_none());
        send(&mut app, KeyCode::Char('u'));
        send(&mut app, KeyCode::Esc);
        assert!(app.pending.is_none());
    }

    #[test]
    fn space_toggles_only_a_service_directory() {
        let mut app = App::default();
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
            assert_eq!(action.args(), ["docker", verb, "media/alpha"]);
        }
        send(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, space), Effect::None);
    }

    #[test]
    fn only_ctrl_c_can_interrupt_a_running_action() {
        let mut app = App::default();
        let interrupt = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(key(&mut app, interrupt), Effect::Quit);
        app.output.start(Action::Updates);
        send(&mut app, KeyCode::Char('q'));
        assert!(app.hint.as_deref().unwrap().contains("Ctrl-C"));
        send(&mut app, KeyCode::Char('v'));
        assert!(app.hint.as_deref().unwrap().contains("Wait"));
        assert_eq!(key(&mut app, interrupt), Effect::Interrupt);
    }

    #[test]
    fn help_blocks_action_keys_until_escape_closes_it() {
        let mut app = App::default();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('?'));
        assert!(app.help);
        send(&mut app, KeyCode::Char('u'));
        assert!(app.pending.is_none());
        send(&mut app, KeyCode::Esc);
        assert!(!app.help);
        send(&mut app, KeyCode::Char('u'));
        assert!(app.pending.is_some());
    }

    #[test]
    fn cannot_confirm_when_the_terminal_hides_the_question() {
        let mut app = App::default();
        app.refresh(Ok(view(&["media"])));
        send(&mut app, KeyCode::Char('u'));
        app.too_small = true;
        send(&mut app, KeyCode::Char('y'));
        assert!(app.pending.is_some());
        assert_eq!(
            key(
                &mut app,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            Effect::Quit
        );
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
