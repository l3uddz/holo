# stack-selection Specification

## Purpose

Define what a stack is, how a `holo docker` command finds the stack or stacks it acts on, and how `holo stack` registers stacks by name, so that a command never acts on a stack that the user did not mean.

## Requirements

### Requirement: Stack layout

A stack SHALL be a directory whose services live in `<name>/compose.yml` in the stack root, with an optional base `compose.yml` in the root. A service directory SHALL count only when it holds a `compose.yml`, and holo SHALL skip hidden directories and `lost+found`. A service directory name that is not UTF-8 SHALL be an error. A service's id SHALL be its name, such as `plex`, and `<stack>/<name>` across stacks, such as `media/plex`.

#### Scenario: Directory without a compose file

- **GIVEN** `notes/` holds no `compose.yml`, and `.cache/` holds one
- **WHEN** holo lists the services
- **THEN** neither `notes` nor `.cache` is a service

#### Scenario: Filesystem root as a stack

- **GIVEN** the registered stack `media` is the root of a filesystem, with `lost+found/` that holo may not enter, and `plex/compose.yml`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout is `enabled   plex`

#### Scenario: Flat service

- **GIVEN** the registered stack `media` has `plex/compose.yml`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout is `enabled   plex`

### Requirement: Choose registered stacks

`holo docker up`, `down`, `config` and `ls` SHALL take registered stack names as words, or none. With no name, they SHALL act on every registered stack, in the order that "Order of the infra stack" sets. Named stacks SHALL run in the order given, each once. An unknown name SHALL fail with the registered names, before any stack runs. With none registered, they SHALL fail with a hint to run `holo stack new <name>` or `holo stack add <name>`. No `holo docker` command SHALL use the current folder.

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

When `up`, `down`, `config`, or `ls` acts on more than one stack, it SHALL run them one after another and stop at the first failure. holo SHALL open each stack only when its turn comes, so the stacks before a moved stack still run. Logs and errors SHALL name each stack by its registered name. When `ls` lists more than one stack, each line SHALL show the full service id `<stack>/<name>`.

#### Scenario: A registered stack was moved

- **GIVEN** stacks `a` and `b` are registered and the directory of `b` no longer exists
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `a`, then fails with an error that names the registered stack `b`

#### Scenario: List two stacks

- **GIVEN** the stack `a` has `web` and the stack `b` has `db`
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout lists `a/web` and `b/db`

### Requirement: Register a stack

`holo stack add <name-or-path> [--name <name>]` SHALL register a stack under the given name, or else under the stack's directory name. A word without `/` that is not `.` or `..` SHALL name the folder inside `stacks_dir`. Any other argument SHALL be an absolute path, and holo SHALL refuse a relative path. holo SHALL accept a directory with a service, a base `compose.yml`, or `.holo-stack`, write the marker if missing, and refuse a service directory of a registered or marked stack.

#### Scenario: Register and list

- **WHEN** the user runs `holo stack add /srv/media --name media`, then `holo stack ls`
- **THEN** stdout lists `media` with `/srv/media`

#### Scenario: Bare name in the stacks home

- **GIVEN** `stacks_dir` is `/home/alice/holo`, and `/home/alice/holo/media` has the service `plex`
- **WHEN** the user runs `holo stack add media` in any folder
- **THEN** holo registers `media` at `/home/alice/holo/media`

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

- **GIVEN** the registered stack `/srv/stack` has the services `plex` and `web`
- **WHEN** the user runs `holo stack add /srv/stack/plex`
- **THEN** holo refuses it and says to register the stack at `/srv/stack`

#### Scenario: Stack with a base file in the stacks home

- **GIVEN** `stacks_dir` is `/home/alice/holo`, which is no stack, and `/home/alice/holo/infra` has a base `compose.yml` and the service `caddy`
- **WHEN** the user runs `holo stack add infra`
- **THEN** holo registers `infra` and writes `/home/alice/holo/infra/.holo-stack`

#### Scenario: Empty stack

- **GIVEN** a directory `/srv/media` that holds only the empty file `.holo-stack`
- **WHEN** the user runs `holo stack add /srv/media`
- **THEN** holo registers it as `media`

#### Scenario: Not a stack

- **GIVEN** a directory `/srv/notes` with only the folder `drafts/`, which holds no `compose.yml`, no base `compose.yml`, and no `.holo-stack`
- **WHEN** the user runs `holo stack add /srv/notes`
- **THEN** holo refuses it with an error that names `holo stack new`, and registers nothing

### Requirement: Registration rules

A stack name SHALL start with a letter or digit and use only letters, digits, `_`, `.`, and `-`. A stack path SHALL be absolute, UTF-8, free of `..`, and have a directory name. holo SHALL refuse a name that is already registered. It SHALL refuse a path that is already registered, also through a link. It SHALL also refuse matching directory names because they give both stacks the same Compose project name. It SHALL report a taken stack name before a path or directory name clash.

#### Scenario: Filesystem root as a stack path

- **WHEN** the user runs `holo stack add / --name media`
- **THEN** holo fails with an error that the stack path cannot be the filesystem root, and registers nothing

#### Scenario: Taken stack name and same Compose project name

- **GIVEN** `/srv/a/media` is registered as `media`
- **WHEN** the user runs `holo stack add /srv/b/media --name media` for an existing stack folder
- **THEN** holo fails with an error that a stack named `media` is already registered

#### Scenario: Same Compose project name

- **GIVEN** `/srv/a/prod` is registered as `prod`
- **WHEN** the user runs `holo stack add /srv/b/prod --name other`
- **THEN** holo refuses it, because both stacks would be Compose project `prod`

#### Scenario: Link to a registered stack folder

- **GIVEN** `/srv/media` is registered as `media` and `/srv/mirror` links to it
- **WHEN** the user runs `holo stack add /srv/mirror`
- **THEN** holo reports that `/srv/mirror` is already registered as `media` at `/srv/media` and registers nothing

### Requirement: Registered stacks must not be nested

`holo stack add` and stack creation SHALL refuse a stack that lies inside a registered stack or contains one. holo SHALL compare the path components after resolving symlinks where possible. It SHALL name the paths and the registered stack. When creation fails because the new folder lies inside a registered stack, holo SHALL suggest setting `stacks_dir` to a folder outside that stack.

If a path does not exist yet, holo SHALL resolve links in the existing part of that path before comparing it.

#### Scenario: Register a stack inside a registered stack

- **GIVEN** `media` is registered at `/srv/media` and `/srv/media/x/inner` holds a stack
- **WHEN** the user runs `holo stack add /srv/media/x/inner`
- **THEN** holo names both paths, reports that the new stack lies inside `media`, and registers nothing

#### Scenario: Register a stack around a registered stack

- **GIVEN** `inner` is registered at `/srv/media/x/inner` and `/srv/media` holds a stack
- **WHEN** the user runs `holo stack add /srv/media`
- **THEN** holo names both paths, reports that `inner` lies inside the new stack, and registers nothing

#### Scenario: Create a stack inside a registered stack

- **GIVEN** `stacks_dir` is `/srv/media/stacks` and `media` is registered at `/srv/media`
- **WHEN** the user runs `holo stack new inner`
- **THEN** holo refuses and tells the user to set `stacks_dir` to a folder outside `media`

#### Scenario: Create a stack through a link above missing folders

- **GIVEN** `outer` is registered at `/srv/outer` and `/srv/alias` links to `/srv/outer`
- **AND** `stacks_dir` is `/srv/alias/missing` and that folder does not exist
- **WHEN** the user runs `holo stack new inner`
- **THEN** holo exits with 1, names `outer`, and creates no folders or registry entries

### Requirement: List and remove stacks

`holo stack ls` SHALL print one line per registered stack on stdout: `enabled` or `disabled` padded to 9 characters, then the name and path, and SHALL mark a directory that no longer exists with `(missing)`. A missing directory SHALL show `enabled`. `holo stack rm <name>` SHALL unregister the stack and leave its files alone, and SHALL fail for an unknown name.

#### Scenario: Missing directory

- **GIVEN** the directory of the registered stack `old` was deleted
- **WHEN** the user runs `holo stack ls`
- **THEN** the `old` line ends with `(missing)`

#### Scenario: Disabled stack listed

- **GIVEN** the disabled stack `media`
- **WHEN** the user runs `holo stack ls`
- **THEN** the `media` line starts with `disabled`

### Requirement: Registry storage

holo SHALL store registered stacks in the `[stacks]` table of the config file, as `name = "/path"`. It SHALL apply the registration rules to these entries when it loads the file. A path that is not a TOML string SHALL be an error. `holo stack add` and `holo stack rm` SHALL change the table under the lock of the config file, and SHALL check their change against the file that they read under that lock.

#### Scenario: Stack path is not a string

- **GIVEN** the config file holds `[stacks]` with `media = 1`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `stacks.media` must be a string

#### Scenario: Config lists the filesystem root as a stack path

- **GIVEN** the config file holds `[stacks]` with `media = "/"`
- **WHEN** holo loads the file
- **THEN** it fails with an error that the path for `media` cannot be the filesystem root

#### Scenario: Concurrent registrations

- **WHEN** ten `holo stack add` commands register ten different stacks at the same time
- **THEN** each succeeds, and `holo stack ls` lists all ten

#### Scenario: Same name at the same time

- **WHEN** two `holo stack add --name media` commands for two different stacks with different directory names run at the same time
- **THEN** one succeeds, the other fails with an error that a stack named `media` is already registered, and the config file holds one `media` entry

### Requirement: Empty stack

A directory with the marker `.holo-stack` and no service SHALL be an empty stack. `holo docker ls` SHALL list no service for it, and `holo update` SHALL find no template in it. `holo docker up` SHALL write the marker into a stack that has a service or a base `compose.yml` and lacks it, and never into one without. holo SHALL never remove the marker.

#### Scenario: List an empty stack

- **GIVEN** the registered stack `media` holds only `.holo-stack`
- **WHEN** the user runs `holo docker ls media`
- **THEN** holo prints no service and exits with success

#### Scenario: Last service removed

- **GIVEN** the registered stack `media` has `plex` and no `.holo-stack`
- **WHEN** the user runs `holo docker up media`, then removes `plex`
- **THEN** `media` has `.holo-stack`, so it is an empty stack and not an empty mount point

#### Scenario: Up never marks an empty directory

- **GIVEN** the registered stack `media` is an empty directory because its mount is not up
- **WHEN** the user runs `holo docker up media`
- **THEN** holo writes no `.holo-stack` into it

### Requirement: Create a stack

`holo stack new <name>` SHALL create the folder `<name>` inside `stacks_dir`, with the empty file `.holo-stack` and no other file, and register it as `<name>`. It SHALL create `stacks_dir` and its missing parents first. It SHALL log that it created and registered the stack, with its path, and then the `holo docker new <name>/<service> --image <image>` command that adds a service.

#### Scenario: New stack in the default home

- **GIVEN** an empty config file and `HOME=/home/alice`, and no `/home/alice/holo` folder
- **WHEN** the user runs `holo stack new media`
- **THEN** holo creates `/home/alice/holo/media/.holo-stack`
- **AND** `holo stack ls` lists `media` at `/home/alice/holo/media`
- **AND** stderr names `holo docker new media/<service> --image <image>`

#### Scenario: Add a service to the new stack

- **GIVEN** the user ran `holo stack new media`
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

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

### Requirement: Order of the infra stack

With no stack name, `holo docker up`, `config` and `ls` SHALL act on the registered stack `infra` first and then on the others in name order. `holo docker down` SHALL act on the others in name order and then on `infra`. Stacks named on the command line SHALL keep the order given, also when one of them is `infra`.

#### Scenario: Up starts infra first

- **GIVEN** the stacks `apps`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `infra`, then `apps`, then `media`

#### Scenario: Down stops infra last

- **GIVEN** the stacks `apps`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops `apps`, then `media`, then `infra`

#### Scenario: List with infra

- **GIVEN** the stack `apps` has `web` and the stack `infra` has `caddy`
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout lists `infra/caddy` before `apps/web`

#### Scenario: Named stacks keep their order

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker down infra media`
- **THEN** holo stops `infra`, then `media`

### Requirement: Old layout refused

holo SHALL refuse a stack whose root has a `core` or `app` folder without its own `compose.yml`, the layout of older holo versions, wherever it opens the stack. A `compose.yml` that is a link SHALL count as the folder's own, also when its target is missing. The error SHALL name the stack's path and say to move each service folder in `core/` and `app/` up one level into the stack root, then remove `core/` and `app/`. holo SHALL change nothing in that stack.

#### Scenario: Up of an old stack

- **GIVEN** the registered stack `media` has `app/plex/compose.yml`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that says to move the service folders in `core/` and `app/` up one level, and runs no `docker` command

#### Scenario: Empty old folders

- **GIVEN** the registered stack `media` has `plex/compose.yml` and an empty `app/` folder
- **WHEN** the user runs `holo docker ls media`
- **THEN** holo fails with the same error

#### Scenario: Service named app

- **GIVEN** the registered stack `media` has `app/compose.yml`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout is `enabled   app`

#### Scenario: Register an old stack

- **GIVEN** `/srv/old` has `core/dockflare/compose.yml`
- **WHEN** the user runs `holo stack add /srv/old`
- **THEN** holo fails with the same error, and registers nothing

### Requirement: Enable and disable a stack

`holo stack disable <name>` SHALL create an empty regular file `.disabled` in the root of the registered stack `<name>`. `holo stack enable <name>` SHALL remove it. A stack is disabled while its root holds that regular file. Both commands SHALL run no `docker` command and leave each service's `.disabled` file alone. They SHALL fail for an unknown name, a missing folder, or the old layout. When nothing changes, they SHALL note that the stack is already in that state and exit with 0.

#### Scenario: Disable a stack

- **GIVEN** the registered stack `media` with running containers
- **WHEN** the user runs `holo stack disable media`
- **THEN** holo writes `media/.disabled`, stops no container, and says that `holo docker up` skips the stack and that `holo docker down media` stops its containers

#### Scenario: Enable a stack

- **GIVEN** the disabled stack `media` whose service `plex` is disabled
- **WHEN** the user runs `holo stack enable media`
- **THEN** holo removes `media/.disabled`, keeps `media/plex/.disabled`, and says to run `holo docker up media`

#### Scenario: Already disabled

- **GIVEN** the disabled stack `media`
- **WHEN** the user runs `holo stack disable media`
- **THEN** holo notes that `media` is already disabled and exits with 0

#### Scenario: Disable the infra stack

- **WHEN** the user runs `holo stack disable infra`
- **THEN** holo disables it and warns that `holo docker up` doesn't start or update the host-wide services while it is disabled

#### Scenario: Help names the infra effect

- **WHEN** the user runs `holo stack disable --help`
- **THEN** the help says that disabling `infra` keeps `holo docker up` from starting or updating the tunnel, the proxy and autoheal

#### Scenario: Empty mount point

- **GIVEN** the registered stack `media` is an empty folder, as an unmounted filesystem leaves it
- **WHEN** the user runs `holo stack disable media` or `holo stack enable media`
- **THEN** holo fails with an error that `media` is not a stack, which says to mount it or run `holo stack rm media`, and writes no `.disabled` file

### Requirement: Disabled stacks in every-stack commands

With no stack names:
- `holo docker up` and `holo docker config` SHALL skip each disabled stack with a note that names `holo stack enable <name>`, and SHALL exit with 0 when they skip every stack;
- `holo docker down` SHALL run a disabled stack like any other;
- `holo docker ls` SHALL list a disabled stack's services, each with the state `disabled`, and note on stderr that the stack is disabled.

A stack whose folder is missing SHALL count as enabled.

#### Scenario: Up skips a disabled stack

- **GIVEN** the registered stacks `apps` and `media`, and `media` is disabled
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `apps`, notes that it skipped `media` and how to enable it, and exits with 0

#### Scenario: Down still stops a disabled stack

- **GIVEN** the disabled stack `media`
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs `docker compose down` for `media` too

#### Scenario: Enabled again

- **GIVEN** `holo stack enable media` after `holo stack disable media`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `media` with each service's own state

#### Scenario: Ls shows the services of a disabled stack as disabled

- **GIVEN** the registered stacks `apps` and `media`, `media` is disabled, and its service `plex` is enabled
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout holds the line `disabled  media/plex`, and stderr notes that `media` is disabled

### Requirement: Disabled stack named on the command line

`holo docker up <name>…` SHALL fail before any stack runs when a named stack is disabled, with ``stack `<name>` is disabled; run `holo stack enable <name>` first``. `holo docker config <name>` and `holo docker ls <name>` SHALL note that the stack is disabled and run, and `ls` SHALL show each of its services as `disabled`. `holo docker down <name>` SHALL run.

#### Scenario: Up names a disabled stack

- **GIVEN** the enabled stack `apps` and the disabled stack `media`
- **WHEN** the user runs `holo docker up apps media`
- **THEN** holo fails, names `holo stack enable media`, and runs no `docker` command

#### Scenario: Config names a disabled stack

- **GIVEN** the disabled stack `media`
- **WHEN** the user runs `holo docker config media`
- **THEN** holo notes that `media` is disabled and validates it

### Requirement: Atomic stack registration rollback

If writing `.holo-stack` fails after `holo stack add` updates the configuration registry, holo SHALL roll back the registry entry so no half-registered stack remains in `config.toml`.

#### Scenario: Marker write fails during stack add

- **GIVEN** a directory `/srv/ro-stack` has a service `web` but denies creating `.holo-stack`
- **WHEN** the user runs `holo stack add /srv/ro-stack`
- **THEN** holo fails and removes the newly added entry so `ro-stack` is not left registered in `config.toml`

### Requirement: Locked stack nesting check

`holo stack add` and stack creation SHALL evaluate the stack-nesting check inside the configuration file lock so concurrent registrations cannot create nested stacks.

#### Scenario: Concurrent nested stack registration is prevented under the lock

- **GIVEN** two commands concurrently attempt to register `/srv/outer` and `/srv/outer/inner`
- **WHEN** both acquire the configuration lock in sequence
- **THEN** the second registration sees the first inside the lock and refuses the nested stack
