## MODIFIED Requirements

### Requirement: Built-in commands and plugins

holo SHALL provide the built-in commands `backup`, `config`, `docker`, `env`, `plugin`, `restore`, `stack`, and `update`. For any other command name, holo SHALL run `holo-<name>` with the remaining arguments: the managed plugin when one is installed with that name, else the program from `PATH`. It SHALL exit with that program's exit code. The help text SHALL say that other commands run a managed plugin or a `holo-<name>` from `PATH`.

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

#### Scenario: Built-in backup

- **GIVEN** an executable `holo-backup` on `PATH`
- **WHEN** the user runs `holo backup ls`
- **THEN** holo runs its built-in `backup`, not `holo-backup`

## ADDED Requirements

### Requirement: Hidden helper command

holo SHALL keep the hidden command `__helper`, which only holo's backup helper container runs. It SHALL not appear in help, and SHALL run without reading the config file. A plugin SHALL not be able to take its name.

#### Scenario: Not in help

- **WHEN** the user runs `holo --help`
- **THEN** the help lists `backup` and `restore`, and doesn't list `__helper`
