# cli Specification

## Purpose

Define how the `holo` binary dispatches commands, reports progress, and runs external plugins, so that every command logs the same way and a plugin can extend holo in any language.

## Requirements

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

### Requirement: Safe plugin names

holo SHALL run a plugin only when its name is not empty, does not start with `-`, and contains only ASCII letters, digits, `-`, and `_`. It SHALL reject any other name as an invalid command name, so a name can never form a path.

#### Scenario: Name with a path separator

- **WHEN** the user runs `holo ../x` or `holo a.b`
- **THEN** holo fails with an invalid command name error and runs nothing

### Requirement: Plugin environment

holo SHALL pass each plugin the inherited environment plus every `HOLO_*` preference that has a value, every variable stored with `holo env` that has an effective value, and `HOLO_LOG` set to holo's log level (`off`, `error`, `warn`, `info`, `debug`, or `trace`).

#### Scenario: Plugin reads the preferences

- **GIVEN** `public_domain` is set to `example.com`
- **WHEN** holo runs a plugin at the default verbosity
- **THEN** the plugin sees `HOLO_PUBLIC_DOMAIN=example.com`, `HOLO_DATA_DIR=/opt`, and `HOLO_LOG=info`

#### Scenario: Plugin reads a stored variable

- **GIVEN** `holo env set TUNNEL_TOKEN abc123xyz` ran
- **WHEN** holo runs a plugin
- **THEN** the plugin sees `TUNNEL_TOKEN=abc123xyz`

### Requirement: Logging and verbosity

holo SHALL write logs to stderr and only command results to stdout. The default level SHALL be `info`, with one line for each user-visible step. `-v` SHALL add debug output, which includes every command that holo runs. `-vv` SHALL add trace output, which includes the variables passed to each command, with the values of all but `HOLO_*` variables masked. `-q` SHALL show only warnings and errors. Timestamps, log targets and level names SHALL appear only at debug and trace.

#### Scenario: Default level

- **WHEN** the user runs `holo docker config`
- **THEN** stderr shows the steps, such as `✓ configuration is valid`, but not the `docker` commands
- **AND** no line starts with `INFO`

#### Scenario: Debug and trace

- **WHEN** the user runs `holo -v docker config`
- **THEN** stderr shows each command, such as ``running `docker compose …` ``, with timestamps, targets and level names
- **AND** with `-vv`, stderr also shows the variables, such as `with HOLO_DATA_DIR=/opt`

#### Scenario: Stored variable at trace

- **GIVEN** `TUNNEL_TOKEN` holds `abc123xyz`
- **WHEN** the user runs `holo -vv docker config`
- **THEN** stderr shows `with TUNNEL_TOKEN=a********z` and never `abc123xyz`

#### Scenario: Quiet

- **WHEN** the user runs `holo -q docker config` and nothing goes wrong
- **THEN** stderr is empty

### Requirement: Errors and exit codes

holo SHALL report a failed command as one error line on stderr, with its context, and SHALL exit with a failure code. `holo update` and `holo docker templates` SHALL log one error line for each failure, which items can share, and `templates check` one for each problem. A successful built-in command SHALL exit with 0. holo SHALL load the configuration and the env file before it runs any command, so an invalid config file, env file or `HOLO_*` override stops every command.

#### Scenario: Invalid config file

- **GIVEN** the config file holds an unknown key
- **WHEN** the user runs any holo command
- **THEN** holo fails with an error that names the file and the key

#### Scenario: Invalid env file

- **GIVEN** `env.toml` holds a value that is not a string
- **WHEN** the user runs any holo command
- **THEN** holo fails with an error that names the file and the variable, without its value

### Requirement: Broken pipe on stdout

When a downstream reader closes stdout before a built-in command finishes writing results, holo SHALL stop writing to stdout without printing a broken-pipe error on stderr and SHALL preserve the command's normal exit status.

#### Scenario: Downstream pipe closes stdout early

- **GIVEN** a built-in command that writes results to stdout, such as `holo backup show latest` or `holo completions bash`
- **WHEN** the reader closes stdout before all output is read, such as piping into `head -n 1`
- **THEN** holo writes no broken-pipe error to stderr and preserves its normal exit status

### Requirement: Message icons

At the default level and with `-q`, each log line SHALL start with the icon of its kind, a space, and the message: `→` for a step that starts, `✓` for a step that finished, `·` for a note such as a skipped step, `!` for a warning and `✗` for an error. A detail of the line before it, such as one item of a numbered list, SHALL have no icon and SHALL be indented by four spaces.

#### Scenario: Steps, results and notes

- **WHEN** the user runs `holo docker up` on a stack with an image from `ghcr.io`, without `GHCR_TOKEN`
- **THEN** stderr shows `· GHCR_TOKEN not set; skipping GHCR login`, `→ pulling images` and `✓ stack is up`

#### Scenario: Warnings and errors

- **WHEN** a command logs a warning and then fails
- **THEN** the warning line starts with `! ` and the error line starts with `✗ `

#### Scenario: Numbered next steps

- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** stderr shows a line `· next steps for caddy:` and each numbered step below it indented by four spaces, without an icon

### Requirement: Colour

holo SHALL colour the icons only when stderr is a terminal and `NO_COLOR` is unset or empty. This rule SHALL hold at every level. Without colour, the lines SHALL keep the same icons and text.

#### Scenario: Plain output when piped

- **GIVEN** stderr is not a terminal
- **WHEN** the user runs any holo command
- **THEN** stderr has the same icons and no colour codes

#### Scenario: NO_COLOR

- **GIVEN** stderr is a terminal and `NO_COLOR=1`
- **WHEN** the user runs any holo command
- **THEN** stderr has no colour codes

### Requirement: Command output under its step

When holo shows the output of a command it runs, such as `docker compose pull`, it SHALL write each line of that output, from the command's stdout and its stderr, to its own stderr, indented by four spaces, as soon as the line is complete. Output that holo captures and does not show, such as that of `docker compose config`, SHALL stay hidden.

#### Scenario: Output below the step

- **WHEN** the user runs `holo docker up` and `docker compose pull` prints `redis Pulled`
- **THEN** stderr shows `→ pulling images` followed by the line `    redis Pulled`

#### Scenario: Live output

- **WHEN** `docker compose pull` prints one line, waits, and prints another
- **THEN** holo writes the first line, indented, before the second one is printed

#### Scenario: Output order

- **WHEN** a command writes a line to stdout, then one to stderr, then one to stdout
- **THEN** holo shows the three lines in that order

#### Scenario: Quiet

- **WHEN** the user runs `holo -q docker up` and `docker compose pull` prints `redis Pulled`
- **THEN** stderr shows `    redis Pulled`, and no log line

#### Scenario: Last line without a newline

- **WHEN** a command's output ends without a newline
- **THEN** holo still writes that last line, indented, followed by a newline

### Requirement: Hidden helper command

holo SHALL keep the hidden command `__helper`, which only holo's backup helper container runs. It SHALL not appear in help, and SHALL run without reading the config file. A plugin SHALL not be able to take its name.

#### Scenario: Not in help

- **WHEN** the user runs `holo --help`
- **THEN** the help lists `backup` and `restore`, and doesn't list `__helper`

### Requirement: Shell completions

`holo completions <shell>` SHALL write a completion script for `holo` to stdout for `bash`, `elvish`, `fish`, `powershell`, or `zsh`, and exit with 0. It SHALL omit hidden commands such as `__helper` and SHALL reject unknown shells with a usage error.

#### Scenario: Generate completions for each supported shell

- **WHEN** the user runs `holo completions <shell>` for `bash`, `elvish`, `fish`, `powershell`, or `zsh`
- **THEN** stdout contains a non-empty completion script for `holo` without `__helper`, stderr is empty, and holo exits with 0

#### Scenario: Unknown shell

- **WHEN** the user runs `holo completions tcsh`
- **THEN** holo fails with a usage error listing the supported shells

### Requirement: JSON output for read-only listing and status commands

The commands `holo config list`, `holo stack ls`, `holo docker ls`, `holo docker ps`, `holo docker templates`, `holo backup ls` (local, `--remote`, and `--all`), `holo backup show`, `holo system btrfs status`, `holo system doctor`, and `holo plugin ls` SHALL accept `--json` and write valid JSON to stdout. They SHALL preserve their exit codes, keep stored `holo env` values out of JSON output (masking them in `backup show` rules and errors), and leave `holo env` without a `--json` flag.

#### Scenario: Machine-readable listings and empty arrays

- **WHEN** the user runs `holo config list --json`, `holo stack ls --json`, `holo docker ls --json`, `holo docker ps --json`, or `holo plugin ls --json`
- **THEN** stdout is a valid JSON array containing the structured entries (or `[]` when empty)
- **AND** default output without `--json` is unchanged

#### Scenario: Backup list and show JSON output

- **WHEN** the user runs `holo backup ls --json` (with or without `--remote` or `--all`) or `holo backup show --json`
- **THEN** stdout is a valid JSON object containing the runs or manifest details
- **AND** stored `holo env` values are masked in `backup show --json` exclusion rules and errors

#### Scenario: System status and doctor JSON output

- **WHEN** the user runs `holo system btrfs status --json` or `holo system doctor --json`
- **THEN** stdout is a valid JSON object containing the filesystem report or diagnostic checks
- **AND** `holo system doctor --json` exits with 1 when any check has status `fail` and 0 otherwise
- **AND** no stored `holo env` value appears in stdout

### Requirement: Terminal interrupts during plugin execution

When holo can read the inherited signal settings, it SHALL let the plugin handle SIGINT and SIGQUIT sent to the foreground process group and wait for it to finish. Holo SHALL return the plugin's exit code or 128 plus its terminating signal.

If the calling shell ignores SIGINT or SIGQUIT, holo SHALL preserve that choice for each signal when starting the plugin. If holo cannot determine the inherited settings, it SHALL leave both signals unchanged.

#### Scenario: A plugin cleans up after Ctrl-C

- **GIVEN** a plugin handles SIGINT by finishing cleanup and exiting with 7
- **WHEN** the user presses Ctrl-C
- **THEN** holo waits for cleanup and exits with 7

#### Scenario: A shell ignores one terminal signal

- **GIVEN** the calling shell ignores SIGINT and the plugin handles SIGQUIT
- **WHEN** the group receives SIGINT and then SIGQUIT
- **THEN** the plugin survives SIGINT and holo returns the exit code from its SIGQUIT handler
