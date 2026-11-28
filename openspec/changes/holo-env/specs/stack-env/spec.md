## Purpose

Define how `holo env` stores key settings for stacks on the host and passes them to `docker` and plugins, so that a standard setup needs no hand-edited `.env` file and secrets never show in holo's output.

## ADDED Requirements

### Requirement: Env file location

holo SHALL store the variables in `env.toml`, in the directory of the config file. A missing file SHALL mean that no variables are stored. `holo env path` SHALL print the path on stdout.

#### Scenario: Next to HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=/tmp/holo/config.toml`
- **WHEN** the user runs `holo env path`
- **THEN** stdout is `/tmp/holo/env.toml`

### Requirement: Variable names

A name SHALL start with an uppercase letter or `_` and contain only uppercase letters, digits and `_`. holo SHALL refuse a name that starts with `HOLO_`, `COMPOSE_`, `DOCKER_`, `BUILDKIT_` or `LC_`, and the names `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG` and `TERM`. The error SHALL name the rule that the name breaks.

#### Scenario: Lowercase name

- **WHEN** the user runs `holo env set tunnel_token abc`
- **THEN** holo fails with an error that names the allowed characters, and stores nothing

#### Scenario: Reserved prefix

- **WHEN** the user runs `holo env set HOLO_DATA_DIR /srv`
- **THEN** holo fails with an error that says names starting with `HOLO_` are reserved and points to `holo config`

### Requirement: Store a variable

`holo env set NAME VALUE` SHALL store the value. Without `VALUE`, holo SHALL ask for it without echoing it when stdin is a terminal, and otherwise read all of stdin and drop one trailing line break. holo SHALL refuse an empty value. It SHALL log `stored NAME in <path>` and never the value.

#### Scenario: Value from stdin

- **WHEN** the user runs `printf 'abc123xyz\n' | holo env set TUNNEL_TOKEN`
- **THEN** `holo env get TUNNEL_TOKEN` prints `abc123xyz`
- **AND** stderr shows `stored TUNNEL_TOKEN in <path>` and not the value

#### Scenario: Empty value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN ""`
- **THEN** holo fails with an error that says to use `holo env unset` instead

### Requirement: Read and remove a variable

`holo env get NAME` SHALL print the effective value in full on stdout. It SHALL fail when the variable has no value. `holo env unset NAME` SHALL remove a stored variable and log it, and SHALL log that the variable was not stored when it was missing.

#### Scenario: Unknown variable

- **WHEN** the user runs `holo env get MISSING`
- **THEN** holo fails with an error that says `MISSING` is not stored

### Requirement: Masked values

Everywhere except `holo env get`, holo SHALL show a stored value only masked. A masked value SHALL be the first character, eight `*` and the last character. A value of eight characters or fewer SHALL show as eight `*`.

#### Scenario: Long value

- **GIVEN** `TUNNEL_TOKEN` holds `abc123xyz`
- **WHEN** holo shows the value outside `holo env get`
- **THEN** it shows `a********z`

#### Scenario: Short value

- **GIVEN** `PIN` holds `1234`
- **WHEN** holo shows the value outside `holo env get`
- **THEN** it shows `********`

### Requirement: List variables

`holo env` and `holo env list` SHALL print one line for each stored variable on stdout, sorted by name, with the name and the masked value. A variable that holo's environment overrides SHALL be marked `(from the environment)` and show the overriding value masked. With no variables, stdout SHALL be empty.

#### Scenario: Two variables

- **GIVEN** `TUNNEL_TOKEN` holds `abc123xyz` and `PIN` holds `1234`
- **WHEN** the user runs `holo env`
- **THEN** stdout lists `PIN` with `********`, then `TUNNEL_TOKEN` with `a********z`

### Requirement: Environment overrides

A non-empty variable in holo's environment SHALL win over the stored variable of the same name: holo SHALL pass the environment's value on, and `get` SHALL print it. `holo env set` and `holo env unset` SHALL save the change and warn when the environment overrides the name.

#### Scenario: One-off value

- **GIVEN** `TUNNEL_TOKEN` is stored
- **WHEN** the user runs `TUNNEL_TOKEN=other holo docker config`
- **THEN** `docker` receives `TUNNEL_TOKEN=other`

### Requirement: Passed to docker and plugins

holo SHALL pass every variable with an effective value to every `docker` command and every plugin that it runs, next to the `HOLO_*` variables.

#### Scenario: Compose reads a stored variable

- **GIVEN** `TUNNEL_TOKEN` is stored and a service uses `${TUNNEL_TOKEN}`
- **WHEN** the user runs `holo docker up`
- **THEN** `docker compose` receives `TUNNEL_TOKEN` with the stored value

### Requirement: File permissions

holo SHALL write `env.toml` atomically, with mode 0600, and create its directory when it is missing. When it loads a file that other users can read, holo SHALL warn with the path and the `chmod 600` command, and keep going.

#### Scenario: Readable by others

- **GIVEN** `env.toml` has mode 0644
- **WHEN** the user runs any `holo` command that loads it
- **THEN** holo warns that other users can read the file and suggests `chmod 600 <path>`

### Requirement: Invalid env file

holo SHALL fail when `env.toml` is not TOML, holds a value that is not a string, or holds an invalid name. The error SHALL name the file and the problem, and SHALL never show the file's content or a value.

#### Scenario: Broken TOML

- **GIVEN** `env.toml` holds a line that is not TOML
- **WHEN** the user runs any `holo` command that loads it
- **THEN** holo fails with an error that names the file, and the line does not appear in the output
