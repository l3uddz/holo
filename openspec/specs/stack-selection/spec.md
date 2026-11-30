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

When the search finds no stack, holo SHALL fail without running `docker`. The error SHALL say what holo expected and suggest `--dir`. It SHALL also suggest `--stack <name>` or `--all` with the registered names, or, when no stack is registered, `holo stack new <name>` and `holo stack add <dir>`.

#### Scenario: Outside every stack

- **GIVEN** stacks `media` and `web` are registered
- **WHEN** the user runs `holo docker up` in a directory that is not inside a stack
- **THEN** holo fails, deploys nothing, and suggests `--stack <name>` or `--all` with the registered names `media, web`

#### Scenario: Nothing registered and no stack here

- **GIVEN** no stack is registered
- **WHEN** the user runs `holo docker ls` in a directory that is not inside a stack
- **THEN** holo fails and suggests `holo stack new <name>` and `holo stack add <dir>`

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

`--stack <name>` SHALL use the registered stack of that name, and SHALL fail with the registered names when the name is unknown. `--all` SHALL select every registered stack in name order, and SHALL fail with a hint to run `holo stack new <name>` or `holo stack add <dir>` when none is registered.

#### Scenario: Registered stack from anywhere

- **GIVEN** the stack `media` is registered
- **WHEN** the user runs `holo docker ls --stack media` in the home directory
- **THEN** holo lists the services of `media`

#### Scenario: Nothing registered

- **WHEN** the user runs `holo docker up --all` and no stack is registered
- **THEN** holo fails and says to create one with `holo stack new <name>` or add one with `holo stack add <dir>`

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

`holo stack add [dir] [--name <name>]` SHALL register the stack at `dir`, by default the current directory, under the given name or else the stack's directory name. It SHALL accept a directory that has a service, a base `compose.yml`, or a `core/` or `app/` folder, and SHALL refuse any other directory. It SHALL refuse a service directory of an enclosing stack, and name that stack.

#### Scenario: Register and list

- **WHEN** the user runs `holo stack add ~/stacks/media --name media`, then `holo stack ls`
- **THEN** stdout lists `media` with the absolute path of the stack

#### Scenario: Service directory

- **WHEN** the user runs `holo stack add` in `stack/app/plex`
- **THEN** holo refuses it and says to register the stack at `stack`

#### Scenario: Empty stack

- **GIVEN** a directory `media` that holds only an empty `app/` folder
- **WHEN** the user runs `holo stack add ./media`
- **THEN** holo registers it as `media`

#### Scenario: Not a stack

- **GIVEN** a directory `notes` with no service, no `compose.yml`, and no `core/` or `app/` folder
- **WHEN** the user runs `holo stack add ./notes`
- **THEN** holo refuses it and registers nothing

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

### Requirement: Register a stack by name

In `holo stack add <dir>`, a `dir` without a `/` that is not `.` or `..` SHALL name the folder `dir` inside `stacks_dir`. Any other `dir` SHALL be a path from the current directory.

#### Scenario: Bare name in the stacks home

- **GIVEN** `stacks_dir` is `/home/alice/holo`, and `/home/alice/holo/base` has the service `core/dockflare`
- **WHEN** the user runs `holo stack add base` in any directory
- **THEN** holo registers `base` at `/home/alice/holo/base`

#### Scenario: Bare name without a stacks home

- **GIVEN** `HOME` is unset and `stacks_dir` is not set
- **WHEN** the user runs `holo stack add base`
- **THEN** holo fails with an error that says to run `holo config set stacks_dir <dir>` or to give a path such as `./base`

### Requirement: Empty stack

A directory with a `core/` or `app/` folder and no service SHALL be an empty stack. `holo docker ls` SHALL list no service for it, and `holo update` SHALL find no template in it. An empty stack SHALL become a stack with services when its first service gets its `compose.yml`.

#### Scenario: List an empty stack

- **GIVEN** the registered stack `media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker ls --stack media`
- **THEN** holo prints no service and exits with success

### Requirement: Create a stack

`holo stack new <name>` SHALL create the folder `<name>` inside `stacks_dir`, with empty `core/` and `app/` folders, and register it as `<name>`. It SHALL create `stacks_dir` and its missing parents first. It SHALL log that it created and registered the stack, with its path, and then the `holo docker new app <service> --image <image> --stack <name>` command that adds a service.

#### Scenario: New stack in the default home

- **GIVEN** an empty config file and `HOME=/home/alice`, and no `/home/alice/holo` folder
- **WHEN** the user runs `holo stack new media`
- **THEN** holo creates `/home/alice/holo/media/core` and `/home/alice/holo/media/app`
- **AND** `holo stack ls` lists `media` at `/home/alice/holo/media`
- **AND** stderr names `holo docker new app <service> --image <image> --stack media`

#### Scenario: Add a service to the new stack

- **GIVEN** the user ran `holo stack new media`
- **WHEN** the user runs `holo docker new app plex --image example/plex --stack media`
- **THEN** holo creates `app/plex/compose.yml` in `media`

### Requirement: Rules for a new stack

`holo stack new` SHALL accept only a name of lowercase letters, digits, `-` and `_` that starts with a letter or digit, so that Compose uses the folder name as the project name unchanged. It SHALL refuse a path that already exists, a name that is already registered, and a name that is the directory name of a registered stack. It SHALL fail when `stacks_dir` has no value. When it refuses or fails, it SHALL leave no stack folder and no registration behind. A `stacks_dir` that it created MAY stay.

#### Scenario: Existing folder

- **GIVEN** `stacks_dir` holds a folder or file named `media`
- **WHEN** the user runs `holo stack new media`
- **THEN** holo fails, says that the path exists and that `holo stack add` registers an existing stack, and changes nothing

#### Scenario: Name already registered

- **GIVEN** the stack `media` is registered at `/srv/media`
- **WHEN** the user runs `holo stack new media`
- **THEN** holo fails with an error that a stack named `media` is already registered, and creates no folder

#### Scenario: Invalid name

- **WHEN** the user runs `holo stack new Media`
- **THEN** holo fails with an error that names the allowed characters, and creates no folder

#### Scenario: No stacks home

- **GIVEN** `HOME` is unset and `stacks_dir` is not set
- **WHEN** the user runs `holo stack new media`
- **THEN** holo fails with an error that says to run `holo config set stacks_dir <dir>`
