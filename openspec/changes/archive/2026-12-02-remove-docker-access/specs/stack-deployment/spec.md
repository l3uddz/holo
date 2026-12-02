## ADDED Requirements

### Requirement: Infra template services belong in the infra stack

`holo docker up` SHALL refuse a stack other than `infra` with an enabled service from an infra template before any `docker` command. The error SHALL name each such service and the move: `holo docker down <stack>`, `holo stack new infra` unless registered, the folder into `infra`, then `holo docker up`. `config` SHALL warn, and `down` SHALL work as before.

#### Scenario: Up of a stack with a Dockflare service

- **GIVEN** the registered stack `base` has the enabled service `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo fails with an error that names `base/dockflare`, the infra stack, `holo docker down base` and `holo stack new infra`, and runs no `docker` command

#### Scenario: Up of every stack

- **GIVEN** the stacks `base` and `infra` are registered, and `base` holds a service from the `caddy` template
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `infra`, then fails at `base` with that error

#### Scenario: Disabled template service

- **GIVEN** the stack `base` holds a disabled service from the `autoheal` template and no other template service
- **WHEN** the user runs `holo docker up base`
- **THEN** holo deploys `base`, because `up` does not deploy the disabled service

#### Scenario: Edited template file

- **GIVEN** the user edited the body of `base/dockflare/compose.yml`, and its `# holo-template:` line names the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo refuses the stack

#### Scenario: Unreadable template header

- **GIVEN** the stack `base` has `web/compose.yml`, whose first line starts with `# holo-template:` but cannot be parsed
- **WHEN** the user runs `holo docker up base`
- **THEN** holo does not refuse the stack for `web`

#### Scenario: Template service in infra

- **GIVEN** the registered stack `infra` holds `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo deploys `infra`

#### Scenario: Config and down still work

- **GIVEN** the registered stack `base` holds `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker config base`, then `holo docker down base`
- **THEN** `config` logs a warning that names `base/dockflare` and the infra stack, and validates the stack
- **AND** `down` runs `docker compose down` for `base`


## MODIFIED Requirements

### Requirement: Generate line

holo SHALL log `generated .compose.auto.yml for network <network> with <n> service(s)` as a finished step:
- for `holo docker config`, right after it writes the files;
- for `holo docker up`, once the project folder check passes or holo skips the host checks, and never when the check refuses the stack.

`holo docker down` SHALL log the line only at debug level.

#### Scenario: Refused up

- **GIVEN** a container of the stack's project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails and does not log the generate line

#### Scenario: Down

- **WHEN** the user runs `holo docker down`
- **THEN** holo logs `stack is down` without the generate line
- **AND** with `-v`, holo logs the generate line as a debug line

#### Scenario: Up and config

- **WHEN** the user runs `holo docker up` or `holo docker config` on a stack without a clash
- **THEN** holo logs the generate line

## REMOVED Requirements

### Requirement: Infra template services stay in the infra stack

**Reason**: It named `holo docker access`, which is removed.

**Migration**: See "Infra template services belong in the infra stack".

### Requirement: Access on a disabled stack

**Reason**: `holo docker access` is removed.

**Migration**: None needed.
