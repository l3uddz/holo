//! Action dispatch and single-key command shortcuts for stacks and backups.

use ratatui::widgets::ListState;

use crate::action::{Action, CHECK_ID, Destination};
use crate::app::{App, Effect, Overlay, Palette, Pane, REPO_CHANGED, SELECT_RUN};
use crate::form::FieldValue;
use crate::menu::RunAction;

pub(crate) fn action_running(app: &mut App) -> bool {
    if app.output.running() {
        app.hint = Some("Wait for the running action to finish.".into());
        return true;
    }
    false
}

pub(crate) fn request_shortcut(app: &mut App, code: char) -> Effect {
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

pub(crate) fn request(app: &mut App, action: Action) -> Effect {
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

pub(crate) fn dispatch(app: &mut App, action: Action) -> Effect {
    app.overlay = None;
    if action
        .backup_target
        .as_ref()
        .is_some_and(|target| !app.backups.target_matches(target))
    {
        app.hint = Some(REPO_CHANGED.into());
        return Effect::Refresh;
    }
    match action.destination {
        Destination::Pane => Effect::Run(action),
        Destination::Terminal | Destination::Restart => Effect::Handoff(action),
    }
}

fn backup_shortcut(app: &App, code: char) -> Result<Option<Action>, &'static str> {
    match code {
        'c' => Ok(Some(Action::builtin("backup create", vec![], vec![]))),
        'u' => Ok(Some(Action::builtin("backup upload", vec![], vec![]))),
        'p' => Ok(Some(Action::builtin("backup prune", vec![], vec![]))),
        'i' => selected_run_action(app, RunAction::Show).map(Some),
        'v' => selected_run_action(app, RunAction::Verify).map(Some),
        'x' => selected_run_action(app, RunAction::Remove).map(Some),
        _ => Ok(None),
    }
}

fn selected_run_action(app: &App, action: RunAction) -> Result<Action, &'static str> {
    if app.focus != Pane::Backups {
        return Err("Focus the Backups pane to choose a run.");
    }
    let row = app.selected_backup().ok_or(SELECT_RUN)?;
    action.action(row, |remote| app.backups.target_for_run(remote))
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
    use std::path::PathBuf;

    use clap::{Arg, ArgAction, Command};
    use holo_docker::overview::{Overview, StackOverview};

    use super::*;
    use crate::backups::Backups;
    use crate::palette::Catalog;

    fn sample_app() -> App {
        let mut cli = Command::new("holo")
            .subcommand(
                Command::new("update")
                    .arg(Arg::new("check").long("check").action(ArgAction::SetTrue)),
            )
            .subcommand(
                Command::new("docker")
                    .subcommand(Command::new("config").arg(Arg::new("stacks")))
                    .subcommand(Command::new("up").arg(Arg::new("stacks")))
                    .subcommand(Command::new("down").arg(Arg::new("stacks"))),
            );
        cli.build();
        let mut app = App {
            catalog: Catalog::new(&cli),
            backups: Backups::new(|| Ok(None)),
            ..App::default()
        };
        app.refresh(Ok(Overview {
            stacks: vec![StackOverview {
                name: "apps".into(),
                path: PathBuf::from("/srv/apps"),
                enabled: true,
                issue: None,
                rows: Vec::new(),
            }],
            docker_available: true,
        }));
        app
    }

    #[test]
    fn shortcuts_open_selected_palette_run_update_check_and_ignore_output_pane() {
        let mut app = sample_app();

        // `:` opens the palette with row 0 selected.
        request_shortcut(&mut app, ':');
        assert_eq!(app.palette().unwrap().selection.selected(), Some(0));
        app.overlay = None;

        // `v` triggers `update --check`; `c` triggers `docker config apps` without `--check`.
        let update = request_shortcut(&mut app, 'v');
        let Effect::Run(action) = update else {
            panic!("expected Run for update --check");
        };
        assert_eq!(action.args, ["update", "--check"]);

        let config = request_shortcut(&mut app, 'c');
        let Effect::Run(action) = config else {
            panic!("expected Run for docker config");
        };
        assert_eq!(action.args, ["docker", "config", "apps"]);

        // Stack shortcuts `c`/`u`/`d` are disabled while the Output pane has focus.
        app.focus = Pane::Output;
        for code in ['c', 'u', 'd'] {
            assert!(matches!(request_shortcut(&mut app, code), Effect::None));
            assert!(app.pending().is_none());
        }
    }
}
