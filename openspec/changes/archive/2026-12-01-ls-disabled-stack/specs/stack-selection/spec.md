## MODIFIED Requirements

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
