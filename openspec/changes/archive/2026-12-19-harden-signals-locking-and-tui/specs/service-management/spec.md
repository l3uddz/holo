# Spec Delta

## MODIFIED Requirements

### Requirement: Edit a local override in an editor

`holo docker override <service>` without edit flags SHALL open the service's `compose.local.yml` in the editor that `VISUAL` names, else `EDITOR`, else `vi`, skipping empty or whitespace-only variables. holo SHALL run the variable's value as shell text through `sh`, with the file's path as its argument, so it may hold options. holo SHALL wait for the editor to exit.

#### Scenario: Editor from the environment

- **GIVEN** `VISUAL` is unset and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo runs `nano -w` with the path of `web/compose.local.yml`, and waits for it

#### Scenario: Directory in place of the file

- **GIVEN** `web/compose.local.yml` is a directory
- **WHEN** the user runs `holo docker override web`
- **THEN** holo fails with an error that names the path, and opens no editor

#### Scenario: Whitespace-only VISUAL falls back to EDITOR

- **GIVEN** `VISUAL` is `"   "` and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo ignores `VISUAL` and launches `nano -w`

### Requirement: Hangup or termination during an override edit

While the override editor runs, holo SHALL record unignored SIGHUP and SIGTERM (preserving inherited ignores) and wait for the editor to exit. On SIGTERM or SIGHUP targeting holo, holo SHALL forward the signal so the editor terminates without being orphaned behind `sh`. On interruption, holo SHALL remove only an unchanged skeleton it created, skip validation, and fail with an error naming the signal. Default handling SHALL resume after the editor exits.

#### Scenario: Terminal hangup without a save

- **GIVEN** holo created a skeleton
- **WHEN** the editor session ends after a terminal hangup or holo alone receives SIGHUP
- **THEN** holo stops the editor without leaving it orphaned, removes the skeleton, runs no Docker command, and fails with an error naming SIGHUP

#### Scenario: Termination after a save

- **WHEN** the editor has saved a change and holo alone receives SIGTERM
- **THEN** holo terminates the editor cleanly without leaving it orphaned, keeps the edited file, runs no Docker command, and fails with an error naming SIGTERM
