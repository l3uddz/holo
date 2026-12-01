use holo_docker::overview::{Overview, StackOverview};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::{ListState, TableState};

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
}

#[derive(Default)]
pub(crate) struct App {
    pub(crate) view: Option<Overview>,
    pub(crate) config_error: Option<String>,
    pub(crate) focus: Pane,
    pub(crate) stacks: ListState,
    pub(crate) services: TableState,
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
            Pane::Output => {}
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
        return Effect::Quit;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        return Effect::None;
    }
    match key.code {
        KeyCode::Char('q') => return Effect::Quit,
        KeyCode::Char('r') => return Effect::Refresh,
        KeyCode::Left | KeyCode::Char('h') => app.focus = Pane::Stacks,
        KeyCode::Right | KeyCode::Char('l') => app.focus = Pane::Services,
        KeyCode::Tab => app.focus = app.focus.cycle(key.modifiers.contains(KeyModifiers::SHIFT)),
        KeyCode::BackTab => app.focus = app.focus.cycle(true),
        KeyCode::Up | KeyCode::Char('k') => app.move_selection(Move::Up),
        KeyCode::Down | KeyCode::Char('j') => app.move_selection(Move::Down),
        KeyCode::Home | KeyCode::Char('g') => app.move_selection(Move::First),
        KeyCode::End | KeyCode::Char('G') => app.move_selection(Move::Last),
        _ => {}
    }
    Effect::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_docker::overview::ServiceRow;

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
