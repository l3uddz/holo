## MODIFIED Requirements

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

## ADDED Requirements

### Requirement: Message icons

At the default level and with `-q`, each log line SHALL start with the icon of its kind, a space, and the message: `→` for a step that starts, `✓` for a step that finished, `·` for a note such as a skipped step, `!` for a warning and `✗` for an error. A detail of the line before it, such as one item of a numbered list, SHALL have no icon and SHALL be indented by four spaces.

#### Scenario: Steps, results and notes

- **WHEN** the user runs `holo docker up` without `GHCR_TOKEN`
- **THEN** stderr shows `· GHCR_TOKEN not set; skipping GHCR login`, `→ pulling images` and `✓ stack is up`

#### Scenario: Warnings and errors

- **WHEN** a command logs a warning and then fails
- **THEN** the warning line starts with `! ` and the error line starts with `✗ `

#### Scenario: Numbered next steps

- **WHEN** the user runs `holo docker new core caddy --template caddy`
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
