## MODIFIED Requirements

### Requirement: Built-in commands and plugins

holo SHALL provide the built-in commands `agent`, `backup`, `completions`, `config`, `docker`, `env`, `plugin`, `restore`, `stack`, `system`, `tui`, and `update`. For any other command name, holo SHALL run `holo-<name>` with the remaining arguments. It SHALL use the managed plugin if installed, or the program from `PATH` otherwise. It SHALL exit with that program's exit code. The help text SHALL say that other commands run a managed plugin or a `holo-<name>` from `PATH`.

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

#### Scenario: Built-in terminal UI

- **GIVEN** an executable `holo-tui` on `PATH`
- **WHEN** the user runs `holo tui`
- **THEN** holo uses its built-in terminal UI
- **AND** `holo --help` lists `tui`

## ADDED Requirements

### Requirement: Shell completions

`holo completions <shell>` SHALL write a completion script for `holo` to stdout for `bash`, `elvish`, `fish`, `powershell`, or `zsh`, and exit with 0. It SHALL omit hidden commands such as `__helper` and SHALL reject unknown shells with a usage error.

#### Scenario: Generate completions for each supported shell

- **WHEN** the user runs `holo completions <shell>` for `bash`, `elvish`, `fish`, `powershell`, or `zsh`
- **THEN** stdout contains a non-empty completion script for `holo` without `__helper`, stderr is empty, and holo exits with 0

#### Scenario: Unknown shell

- **WHEN** the user runs `holo completions tcsh`
- **THEN** holo fails with a usage error listing the supported shells
