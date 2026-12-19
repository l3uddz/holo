# stack-env Specification

## Purpose

Define how `holo env` stores key settings for stacks on the host and passes them to `docker` and plugins, so that a standard setup needs no hand-edited `.env` file and secrets never show in holo's output.

## Requirements

### Requirement: Env file location

holo SHALL store the variables in `env.toml`, in the directory of the config file path as given, without resolving symlinks. A missing file SHALL mean that no variables are stored. When `env.toml` is a link to a missing target, holo SHALL fail when it loads the stored variables. When the config file path itself names that `env.toml`, holo SHALL fail before it reads that file and say to rename the config file. `holo env path` SHALL print the path on stdout.

#### Scenario: Env file links to a missing target

- **GIVEN** `env.toml` is a link to a missing target
- **WHEN** the user runs a command that loads stored variables
- **THEN** holo exits with code 1 and reports `<path> is a link to a missing target, so holo cannot read it; mount its target or remove the link`

#### Scenario: Next to HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=/tmp/holo/config.toml`
- **WHEN** the user runs `holo env path`
- **THEN** stdout is `/tmp/holo/env.toml`

#### Scenario: Relative HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=holo.toml`
- **WHEN** the user runs `holo env path`
- **THEN** stdout is `env.toml`, in the current directory

#### Scenario: Config file named env.toml

- **GIVEN** `HOLO_CONFIG=/tmp/holo/env.toml`
- **AND** the file exists and holds a line that is not TOML
- **WHEN** the user runs any holo command
- **THEN** holo fails with an error that says the config file cannot be named `env.toml`
- **AND** no content of the file appears in the output

### Requirement: Variable names

A name SHALL start with an uppercase letter or `_` and hold only uppercase letters, digits and `_`. holo SHALL refuse the prefixes `HOLO_`, `COMPOSE_`, `DOCKER_`, `BUILDKIT_`, `LC_` and `LD_`, and the names `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`, `TERM`, `BASH_ENV` and `ENV`. The error SHALL name the broken rule and SHALL not repeat the name, which may be a misplaced value.

#### Scenario: Lowercase name

- **WHEN** the user runs `holo env set tunnel_token abc`
- **THEN** holo fails with an error that names the allowed characters, and stores nothing

#### Scenario: Reserved prefix

- **WHEN** the user runs `holo env set HOLO_DATA_DIR /srv`
- **THEN** holo fails with an error that says names starting with `HOLO_` are reserved and points to `holo config`

### Requirement: Store a variable

`holo env set NAME VALUE` SHALL store the value. Without `VALUE`, holo SHALL ask for it without echoing when stdin is a terminal, and fail with a hint to use stdin when it cannot; otherwise it SHALL read all of stdin and drop one trailing line break. holo SHALL refuse an empty value, one with a NUL character, or a second value, and no error SHALL repeat an argument. It SHALL log `stored NAME in <path>` and never the value.

#### Scenario: Value from stdin

- **WHEN** the user runs `printf 'abc123xyz\n' | holo env set TUNNEL_TOKEN`
- **THEN** `holo env get TUNNEL_TOKEN` prints `abc123xyz`
- **AND** stderr shows `stored TUNNEL_TOKEN in <path>` and not the value

#### Scenario: Empty value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN ""`
- **THEN** holo fails with an error that says to use `holo env unset` instead

#### Scenario: Value that starts with a dash

- **WHEN** the user runs `holo env set TUNNEL_TOKEN --abc123xyz`
- **THEN** `holo env get TUNNEL_TOKEN` prints `--abc123xyz`

#### Scenario: Second value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN abc 123xyz`
- **THEN** holo fails with an error that says to quote a value that holds spaces, shows neither word, and stores nothing

#### Scenario: Value that looks like an option with a value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN --verbose=abc123xyz`
- **THEN** holo fails with exit code 2 and an error that says to put such a value after `--`, shows no `abc123xyz`, and stores nothing

### Requirement: Read and remove a variable

`holo env get NAME` SHALL print the effective value in full on stdout. It SHALL fail when the variable has no value. `holo env unset NAME` SHALL remove a stored variable and log it, and SHALL log that the variable was not stored when it was missing.

#### Scenario: Unknown variable

- **WHEN** the user runs `holo env get MISSING`
- **THEN** holo fails with an error that says `MISSING` is not stored

### Requirement: Masked values

Everywhere except `holo env get`, holo SHALL show a stored value only masked. A masked value SHALL be the first character, eight `*` and the last character, with a control character such as a line break shown escaped, so a masked value stays on one line. A value of eight characters or fewer SHALL show as eight `*`.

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

A non-empty variable in holo's environment SHALL win over the stored variable of the same name: holo SHALL pass the environment's value on, and `get` SHALL print it, including after variables are stored in the same command. `holo env set` and `holo env unset` SHALL save the change and warn when the environment overrides the name.

#### Scenario: One-off value

- **GIVEN** `TUNNEL_TOKEN` is stored
- **WHEN** the user runs `TUNNEL_TOKEN=other holo docker config`
- **THEN** `docker` receives `TUNNEL_TOKEN=other`

#### Scenario: Environment override persists after storing a new variable

- **GIVEN** `APP_TOKEN` is set in the shell environment and not yet in `env.toml`
- **WHEN** a command stores `APP_TOKEN` in `env.toml` and then reads effective variables or exports them
- **THEN** the shell environment value still wins over the newly stored value

### Requirement: Passed to docker and plugins

holo SHALL pass every stored variable with an effective value, next to `HOLO_*` variables, only to `docker compose` commands that interpolate stack configuration and to external plugins. Every other subprocess (including plain `docker` commands in deploy, ops, cleanup, overview, and backups, non-interpolating template checks, and host probes) SHALL receive only `HOLO_*` host preferences and never stored `holo env` variables.

#### Scenario: Compose reads a stored variable

- **GIVEN** `TUNNEL_TOKEN` is stored and a service uses `${TUNNEL_TOKEN}`
- **WHEN** the user runs `holo docker up`
- **THEN** `docker compose` receives `TUNNEL_TOKEN` with the stored value

#### Scenario: Non-interpolating commands do not receive stored secrets

- **GIVEN** `TUNNEL_TOKEN` is stored in `env.toml` and not set in the shell environment
- **WHEN** holo runs `docker compose config --no-interpolate`, plain `docker` commands (`ps`, `logs`, `restart`, `exec`, `network`, `image`, `login`, `inspect`, or a backup helper container), or host probes such as `id`
- **THEN** the spawned subprocess does not receive `TUNNEL_TOKEN` from `env.toml`

### Requirement: File permissions

holo SHALL write `env.toml` atomically through a new temporary file with mode 0600, which no other process can have opened, and SHALL create the directory when it is missing. It SHALL change `env.toml` only under the lock of the config file, after reading it again under that lock. When it loads a file that other users can read, holo SHALL warn with the path and the `chmod 600` command, and keep going.

#### Scenario: Readable by others

- **GIVEN** `env.toml` has mode 0644
- **WHEN** the user runs any `holo` command that loads it
- **THEN** holo warns that other users can read the file and suggests `chmod 600 <path>`

#### Scenario: Concurrent stores

- **WHEN** ten `holo env set` commands with ten different names run at the same time
- **THEN** each succeeds, and `env.toml` holds all ten variables with mode 0600

#### Scenario: Store and preference at the same time

- **WHEN** `holo env set TUNNEL_TOKEN` and `holo config set hostname server-1` run at the same time
- **THEN** both succeed, and each file holds its change

### Requirement: Invalid env file

holo SHALL fail when `env.toml` is not TOML, or holds a value that is not a string, an invalid name, or a NUL character. The error SHALL name the file and the problem, with a line number for broken TOML. It SHALL never show the file's content: not a value, and not an invalid name.

#### Scenario: Broken TOML

- **GIVEN** `env.toml` holds a line that is not TOML
- **WHEN** the user runs any `holo` command that loads it
- **THEN** holo fails with an error that names the file and the line number, and the line does not appear in the output

### Requirement: Output holo does not control

holo SHALL mask stored values only in its own output. It SHALL pass the output of `docker` commands that it streams, such as `pull` and `up`, through unchanged, as running them by hand would. Plugins SHALL receive the full values and are trusted with them.

#### Scenario: Plugin output

- **GIVEN** a plugin that prints a stored variable
- **WHEN** holo runs the plugin
- **THEN** the plugin's output is passed through unchanged
