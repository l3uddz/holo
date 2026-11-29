## MODIFIED Requirements

### Requirement: Built-in commands and plugins

holo SHALL provide the built-in commands `config`, `docker`, `env`, `plugin`, `stack`, and `update`. For any other command name, holo SHALL run `holo-<name>` with the remaining arguments: the managed plugin when one is installed with that name, else the program from `PATH`. It SHALL exit with that program's exit code. The help text SHALL say that other commands run a managed plugin or a `holo-<name>` from `PATH`.

#### Scenario: Plugin receives its arguments

- **GIVEN** an executable `holo-foo` on `PATH`
- **WHEN** the user runs `holo foo a --flag b`
- **THEN** holo runs `holo-foo a --flag b`, so flags after the plugin name go to the plugin
- **AND** holo exits with the exit code of `holo-foo`

#### Scenario: Managed plugin first

- **GIVEN** a managed plugin `foo`, and another `holo-foo` on `PATH`
- **WHEN** the user runs `holo foo`
- **THEN** holo runs the managed `holo-foo`

#### Scenario: Plugin killed by a signal

- **WHEN** the plugin is killed by a signal
- **THEN** holo exits with 128 plus the signal number, as a shell does

#### Scenario: Unknown command

- **WHEN** the user runs `holo nope`, no plugin `nope` is installed, and no `holo-nope` is on `PATH`
- **THEN** holo fails with an error that names the command and says that there is no built-in command, no installed plugin and no `holo-nope` on `PATH`

#### Scenario: Built-in update

- **GIVEN** an executable `holo-update` on `PATH`
- **WHEN** the user runs `holo update --check`
- **THEN** holo runs its built-in `update`, not `holo-update`

### Requirement: Errors and exit codes

holo SHALL report a failed command as one error line on stderr, with its context, and SHALL exit with a failure code. `holo update` is the exception: it logs one error line for each plugin that failed. A successful built-in command SHALL exit with 0. holo SHALL load the configuration and the env file before it runs any command, so an invalid config file, env file or `HOLO_*` override stops every command.

#### Scenario: Invalid config file

- **GIVEN** the config file holds an unknown key
- **WHEN** the user runs any holo command
- **THEN** holo fails with an error that names the file and the key

#### Scenario: Invalid env file

- **GIVEN** `env.toml` holds a value that is not a string
- **WHEN** the user runs any holo command
- **THEN** holo fails with an error that names the file and the variable, without its value
