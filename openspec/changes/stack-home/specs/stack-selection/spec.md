# Spec Delta

## MODIFIED Requirements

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

### Requirement: Choose registered stacks

`--stack <name>` SHALL use the registered stack of that name, and SHALL fail with the registered names when the name is unknown. `--all` SHALL select every registered stack in name order, and SHALL fail with a hint to run `holo stack new <name>` or `holo stack add <dir>` when none is registered.

#### Scenario: Registered stack from anywhere

- **GIVEN** the stack `media` is registered
- **WHEN** the user runs `holo docker ls --stack media` in the home directory
- **THEN** holo lists the services of `media`

#### Scenario: Nothing registered

- **WHEN** the user runs `holo docker up --all` and no stack is registered
- **THEN** holo fails and says to create one with `holo stack new <name>` or add one with `holo stack add <dir>`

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

## ADDED Requirements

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

### Requirement: Registered stacks in the search

The search from the current directory SHALL also take a directory that is a registered stack, compared after resolving links. The first of the current directory and its parents that has a service or is a registered stack SHALL win. holo SHALL use a registered stack found this way under its registered name.

#### Scenario: Inside a new empty stack

- **GIVEN** the registered stack `media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker new app plex --image example/plex` in the folder of `media`, or in its `app/` folder
- **THEN** holo creates `app/plex/compose.yml` in `media`

#### Scenario: Empty stack inside a stack with services

- **GIVEN** `/srv/home` has the service `app/web`, and the registered stack `media` at `/srv/home/media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker ls` in `/srv/home/media`
- **THEN** holo uses `media`, not the stack at `/srv/home`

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
