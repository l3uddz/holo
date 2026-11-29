## MODIFIED Requirements

### Requirement: Built-in commands and plugins

holo SHALL provide the built-in commands `config`, `docker`, `env`, `plugin`, `stack`, and `update`. For any other command name, holo SHALL run the program `holo-<name>` with the remaining arguments: from the directory that holds holo's own binary when it is there, else from `PATH`. It SHALL exit with that program's exit code. The help text SHALL say that other commands run a `holo-<name>` plugin.

#### Scenario: Plugin receives its arguments

- **GIVEN** an executable `holo-foo` on `PATH`
- **WHEN** the user runs `holo foo a --flag b`
- **THEN** holo runs `holo-foo a --flag b`, so flags after the plugin name go to the plugin
- **AND** holo exits with the exit code of `holo-foo`

#### Scenario: Plugin next to holo

- **GIVEN** an executable `holo-foo` in holo's own directory, which is not on `PATH`, and another `holo-foo` on `PATH`
- **WHEN** the user runs `holo foo`
- **THEN** holo runs the `holo-foo` from its own directory

#### Scenario: Plugin killed by a signal

- **WHEN** the plugin is killed by a signal
- **THEN** holo exits with 128 plus the signal number, as a shell does

#### Scenario: Unknown command

- **WHEN** the user runs `holo nope` and there is no `holo-nope` in holo's directory or on `PATH`
- **THEN** holo fails with an error that names the command and says that there is no built-in command and no `holo-nope` next to holo or on `PATH`

#### Scenario: Built-in update

- **GIVEN** an executable `holo-update` on `PATH`
- **WHEN** the user runs `holo update --check`
- **THEN** holo runs its built-in `update`, not `holo-update`
