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

### Requirement: Choose registered stacks

`holo docker up`, `down`, `config` and `ls` SHALL take zero or more registered stack names as words. With no name, they SHALL act on every registered stack in name order. With names, they SHALL act on those stacks in the order given, each once. An unknown name SHALL fail with the registered names, before any stack runs. When no stack is registered, they SHALL fail with a hint to run `holo stack new <name>` or `holo stack add <name>`. No `holo docker` command SHALL depend on the current folder.

#### Scenario: Registered stack from anywhere

- **GIVEN** the stack `media` is registered
- **WHEN** the user runs `holo docker ls media` in any folder
- **THEN** holo lists the services of `media`

#### Scenario: Every stack by default

- **GIVEN** the stacks `a` and `b` are registered
- **WHEN** the user runs `holo docker config` in the folder of `b`
- **THEN** holo validates `a`, then `b`

#### Scenario: Unknown stack

- **GIVEN** the stacks `a` and `b` are registered
- **WHEN** the user runs `holo docker up a c`
- **THEN** holo fails with an error that names `c` and the registered names `a, b`, and runs no `docker` command

#### Scenario: Nothing registered

- **WHEN** the user runs `holo docker up` and no stack is registered
- **THEN** holo fails and says to create one with `holo stack new <name>` or register one with `holo stack add <name>`

### Requirement: Run several stacks

When `up`, `down`, `config`, or `ls` acts on more than one stack, it SHALL run them one after another and stop at the first failure. holo SHALL open each stack only when its turn comes, so the stacks before a moved stack still run. Logs and errors SHALL name each stack by its registered name. When `ls` lists more than one stack, each line SHALL show the full service id `<stack>/<group>/<name>`.

#### Scenario: A registered stack was moved

- **GIVEN** stacks `a` and `b` are registered and the directory of `b` no longer exists
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `a`, then fails with an error that names the registered stack `b`

#### Scenario: List two stacks

- **GIVEN** the stack `a` has `app/web` and the stack `b` has `core/db`
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout lists `a/app/web` and `b/core/db`

### Requirement: Register a stack

`holo stack add <name-or-path> [--name <name>]` SHALL register a stack under the given name, or else under the stack's directory name. A word without `/` that is not `.` or `..` SHALL name the folder inside `stacks_dir`. Any other argument SHALL be an absolute path, and holo SHALL refuse a relative path. holo SHALL accept a directory that has a service, a base `compose.yml`, or a `core/` or `app/` folder, and refuse a service directory of an enclosing stack.

#### Scenario: Register and list

- **WHEN** the user runs `holo stack add /srv/media --name media`, then `holo stack ls`
- **THEN** stdout lists `media` with `/srv/media`

#### Scenario: Bare name in the stacks home

- **GIVEN** `stacks_dir` is `/home/alice/holo`, and `/home/alice/holo/base` has the service `core/dockflare`
- **WHEN** the user runs `holo stack add base` in any folder
- **THEN** holo registers `base` at `/home/alice/holo/base`

#### Scenario: Bare name without a stacks home

- **GIVEN** `HOME` is unset and `stacks_dir` is not set
- **WHEN** the user runs `holo stack add base`
- **THEN** holo fails with an error that says to run `holo config set stacks_dir <dir>` or to give an absolute path

#### Scenario: Relative path

- **WHEN** the user runs `holo stack add ./media`
- **THEN** holo fails with an error that asks for a stack name in `stacks_dir` or an absolute path, and registers nothing

#### Scenario: No argument

- **WHEN** the user runs `holo stack add`
- **THEN** holo fails with a usage error, and registers nothing

#### Scenario: Service directory

- **WHEN** the user runs `holo stack add /srv/stack/app/plex`
- **THEN** holo refuses it and says to register the stack at `/srv/stack`

#### Scenario: Empty stack

- **GIVEN** a directory `/srv/media` that holds only an empty `app/` folder
- **WHEN** the user runs `holo stack add /srv/media`
- **THEN** holo registers it as `media`

#### Scenario: Not a stack

- **GIVEN** a directory `/srv/notes` with no service, no `compose.yml`, and no `core/` or `app/` folder
- **WHEN** the user runs `holo stack add /srv/notes`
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

### Requirement: Empty stack

A directory with a `core/` or `app/` folder and no service SHALL be an empty stack. `holo docker ls` SHALL list no service for it, and `holo update` SHALL find no template in it. An empty stack SHALL become a stack with services when its first service gets its `compose.yml`.

#### Scenario: List an empty stack

- **GIVEN** the registered stack `media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker ls media`
- **THEN** holo prints no service and exits with success

### Requirement: Create a stack

`holo stack new <name>` SHALL create the folder `<name>` inside `stacks_dir`, with empty `core/` and `app/` folders, and register it as `<name>`. It SHALL create `stacks_dir` and its missing parents first. It SHALL log that it created and registered the stack, with its path, and then the `holo docker new <name>/<service> --image <image>` command that adds a service.

#### Scenario: New stack in the default home

- **GIVEN** an empty config file and `HOME=/home/alice`, and no `/home/alice/holo` folder
- **WHEN** the user runs `holo stack new media`
- **THEN** holo creates `/home/alice/holo/media/core` and `/home/alice/holo/media/app`
- **AND** `holo stack ls` lists `media` at `/home/alice/holo/media`
- **AND** stderr names `holo docker new media/<service> --image <image>`

#### Scenario: Add a service to the new stack

- **GIVEN** the user ran `holo stack new media`
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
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

### Requirement: Reserved stack names

`holo stack new` and `holo stack add` SHALL refuse the stack name `core` or `app`, whether it is given with `--name` or taken from the directory name, because a service address `core/<name>` or `app/<name>` names a group. holo SHALL still load a config file that already registers such a stack.

#### Scenario: Stack named after a group

- **WHEN** the user runs `holo stack new core`, or `holo stack add /srv/app`
- **THEN** holo fails with an error that the name is reserved for a service group, and creates and registers nothing
