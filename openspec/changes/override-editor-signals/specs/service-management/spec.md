# Spec Delta

## ADDED Requirements

### Requirement: Terminal interrupt and quit in the override editor

While the override editor runs, holo SHALL ignore SIGINT and SIGQUIT.
The editor SHALL remain in the foreground process group so it can handle
those signals. Default handling in holo SHALL resume after the editor
exits.

#### Scenario: Editor handles Ctrl-C and saves

- **WHEN** the terminal sends SIGINT while the editor is open, and the editor saves and exits successfully
- **THEN** holo validates the changed override

### Requirement: Hangup or termination during an override edit

While the override editor runs, holo SHALL record SIGHUP and SIGTERM and
wait for the editor's shell to exit. On SIGTERM, holo SHALL forward the
signal to the shell if it is still running. On interruption, holo SHALL
remove only an unchanged skeleton it created, skip validation, and fail
with an error naming the signal. Default handling SHALL resume after the
editor exits.

#### Scenario: Terminal hangup without a save

- **GIVEN** holo created a skeleton
- **WHEN** the editor session ends after a terminal hangup
- **THEN** holo removes the skeleton, runs no Docker command, and fails with an error naming SIGHUP

#### Scenario: Termination after a save

- **WHEN** the editor has saved a change and holo alone receives SIGTERM
- **THEN** holo forwards SIGTERM to the shell, keeps the edited file, runs no Docker command, and fails with an error naming SIGTERM
