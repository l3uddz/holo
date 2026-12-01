## ADDED Requirements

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

### Requirement: Disabled stacks in every-stack commands

With no stack names:
- `holo docker up` and `holo docker config` SHALL skip each disabled stack with a note that names `holo stack enable <name>`, and SHALL exit with 0 when they skip every stack;
- `holo docker down` SHALL run a disabled stack like any other;
- `holo docker ls` SHALL list a disabled stack's services with unchanged stdout, and note on stderr that the stack is disabled.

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

### Requirement: Disabled stack named on the command line

`holo docker up <name>…` SHALL fail before any stack runs when a named stack is disabled, with ``stack `<name>` is disabled; run `holo stack enable <name>` first``. `holo docker config <name>` and `holo docker ls <name>` SHALL note that the stack is disabled and run. `holo docker down <name>` SHALL run.

#### Scenario: Up names a disabled stack

- **GIVEN** the enabled stack `apps` and the disabled stack `media`
- **WHEN** the user runs `holo docker up apps media`
- **THEN** holo fails, names `holo stack enable media`, and runs no `docker` command

#### Scenario: Config names a disabled stack

- **GIVEN** the disabled stack `media`
- **WHEN** the user runs `holo docker config media`
- **THEN** holo notes that `media` is disabled and validates it

## MODIFIED Requirements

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
