# stack-selection Specification

## Purpose

Define what a stack is, how a `holo docker` command finds the stack or stacks it acts on, and how `holo stack` registers stacks by name, so that a command never acts on a stack that the user did not mean.

## Requirements

### Requirement: Stack layout

A stack SHALL be a directory whose services live in `core/<service>/compose.yml` and `app/<service>/compose.yml`, with an optional base `compose.yml` in the stack root. A service directory SHALL count only when it holds a `compose.yml`, and holo SHALL skip hidden directories. A service directory name that is not UTF-8 SHALL be an error. A service's id SHALL be `<group>/<name>`, such as `app/plex`.

#### Scenario: Directory without a compose file

- **GIVEN** `app/notes/` holds no `compose.yml`, and `app/.cache/` holds one
- **WHEN** holo lists the services
- **THEN** neither `app/notes` nor `app/.cache` is a service

### Requirement: Find the stack from the current directory

Without `--dir`, `--stack`, or `--all`, holo SHALL use the first of the current directory and its parents whose `core/` or `app/` holds at least one service. When there is none and the current directory has a `compose.yml`, holo SHALL use the current directory. holo SHALL never search downwards. It SHALL keep a symlinked path as the shell shows it in `$PWD`, as Compose does.

#### Scenario: Inside a service directory

- **WHEN** the user runs `holo docker ls` in `stack/app/plex`
- **THEN** holo uses `stack` as the stack root

#### Scenario: Unrelated core or app directory

- **GIVEN** a source tree with an `app/` directory that holds no service with a `compose.yml`
- **WHEN** the user runs a `holo docker` command there
- **THEN** holo does not take that tree for a stack

### Requirement: No stack found

When the search finds no stack, holo SHALL fail without running `docker`. The error SHALL say what holo expected and suggest `--dir`. It SHALL also suggest `--stack <name>` or `--all` with the registered names, or `holo stack add <dir>` when no stack is registered.

#### Scenario: Outside every stack

- **GIVEN** stacks `media` and `web` are registered
- **WHEN** the user runs `holo docker up` in a directory that is not inside a stack
- **THEN** holo fails, deploys nothing, and suggests `--stack <name>` or `--all` with the registered names `media, web`

### Requirement: Stack options

`--dir <path>`, `--stack <name>`, and `--all` SHALL be global options of `holo docker`, so they may appear before or after the subcommand. The user SHALL give at most one of them, also when they appear at different levels.

#### Scenario: Options at different levels

- **WHEN** the user runs `holo docker --all config --dir x`
- **THEN** holo fails with `use only one of --dir, --stack and --all` and runs nothing

### Requirement: Choose a stack by directory

`--dir` SHALL use the given directory, relative to the current directory, as the stack root without checking its layout. It SHALL fail when the path is not a directory, and that error SHALL NOT suggest registered stacks.

#### Scenario: Bad directory

- **WHEN** the user runs `holo docker ls --dir missing`
- **THEN** holo fails with an error that `missing` is not a directory, without registry hints

### Requirement: Choose registered stacks

`--stack <name>` SHALL use the registered stack of that name, and SHALL fail with the registered names when the name is unknown. `--all` SHALL select every registered stack in name order, and SHALL fail with a hint to run `holo stack add <dir>` when none is registered.

#### Scenario: Registered stack from anywhere

- **GIVEN** the stack `media` is registered
- **WHEN** the user runs `holo docker ls --stack media` in the home directory
- **THEN** holo lists the services of `media`

#### Scenario: Nothing registered

- **WHEN** the user runs `holo docker up --all` and no stack is registered
- **THEN** holo fails and says to add one with `holo stack add <dir>`

### Requirement: Run several stacks

With `--all`, `up`, `down`, `config`, and `ls` SHALL run for each registered stack, one after another, and SHALL stop at the first failure. holo SHALL open each stack only when its turn comes, so the stacks before a moved stack still run. Logs and errors SHALL name each stack by its registered name. When `ls` lists more than one stack, it SHALL prefix each service id with `<stack>:`.

#### Scenario: A registered stack was moved

- **GIVEN** stacks `a` and `b` are registered and the directory of `b` no longer exists
- **WHEN** the user runs `holo docker up --all`
- **THEN** holo deploys `a`, then fails with an error that names the registered stack `b`

### Requirement: Single-stack commands

`enable`, `disable`, `new`, `override`, and `access` SHALL reject `--all` before they open any stack, because they change the files of one stack.

#### Scenario: Change with --all

- **WHEN** the user runs `holo docker --all disable plex`
- **THEN** holo fails with an error that the command changes one stack and says to use `--stack <name>` or `--dir`

#### Scenario: Override with --all

- **WHEN** the user runs `holo docker --all override web --label a=b`
- **THEN** holo fails with the same error, and writes no file

#### Scenario: Access with --all

- **WHEN** the user runs `holo docker --all access dockflare --email me@example.com`
- **THEN** holo fails with the same error, and sends no request

### Requirement: Register a stack

`holo stack add [dir] [--name <name>]` SHALL register the stack at `dir`, by default the current directory, under the given name or else the stack's directory name. It SHALL refuse a directory that has no service and no `compose.yml`. It SHALL refuse a service directory of an enclosing stack, and name that stack.

#### Scenario: Register and list

- **WHEN** the user runs `holo stack add ~/stacks/media --name media`, then `holo stack ls`
- **THEN** stdout lists `media` with the absolute path of the stack

#### Scenario: Service directory

- **WHEN** the user runs `holo stack add` in `stack/app/plex`
- **THEN** holo refuses it and says to register the stack at `stack`

### Requirement: Registration rules

A stack name SHALL start with a letter or digit and use only letters, digits, `_`, `.`, and `-`. A stack path SHALL be absolute, UTF-8, and free of `..`. holo SHALL refuse a name or a path that is already registered. It SHALL also refuse a stack whose directory name equals that of a registered stack, because both would be the same Compose project.

#### Scenario: Same Compose project name

- **GIVEN** `/srv/a/prod` is registered as `prod`
- **WHEN** the user runs `holo stack add /srv/b/prod --name other`
- **THEN** holo refuses it, because both stacks would be Compose project `prod`

### Requirement: List and remove stacks

`holo stack ls` SHALL print each registered name and path on stdout, and SHALL mark a directory that no longer exists with `(missing)`. `holo stack rm <name>` SHALL unregister the stack and leave its files alone, and SHALL fail for an unknown name.

#### Scenario: Missing directory

- **GIVEN** the directory of the registered stack `old` was deleted
- **WHEN** the user runs `holo stack ls`
- **THEN** the `old` line ends with `(missing)`

### Requirement: Registry storage

holo SHALL store registered stacks in the `[stacks]` table of the config file, as `name = "/path"`. It SHALL apply the registration rules to these entries when it loads the file. A path that is not a TOML string SHALL be an error. `holo stack add` and `holo stack rm` SHALL change the table under the lock of the config file, and SHALL check their change against the file that they read under that lock.

#### Scenario: Stack path is not a string

- **GIVEN** the config file holds `[stacks]` with `media = 1`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `stacks.media` must be a string

#### Scenario: Concurrent registrations

- **WHEN** ten `holo stack add` commands register ten different stacks at the same time
- **THEN** each succeeds, and `holo stack ls` lists all ten

#### Scenario: Same name at the same time

- **WHEN** two `holo stack add --name media` commands for two different stacks with different directory names run at the same time
- **THEN** one succeeds, the other fails with an error that a stack named `media` is already registered, and the config file holds one `media` entry
