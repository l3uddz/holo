## ADDED Requirements

### Requirement: Infra template services stay in the infra stack

`holo docker up` SHALL refuse a stack other than `infra` with an enabled service from an infra template before any `docker` command, and `holo docker access` before any Cloudflare request or question. The error SHALL name each such service and the move: `holo docker down <stack>`, `holo stack new infra` unless registered, the folder into `infra`'s `core/`, then `holo docker up`. `config` SHALL warn, and `down` SHALL work as before.

#### Scenario: Up of a stack with a Dockflare service

- **GIVEN** the registered stack `base` has the enabled service `core/dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo fails with an error that names `base/core/dockflare`, the infra stack, `holo docker down base` and `holo stack new infra`, and runs no `docker` command

#### Scenario: Up of every stack

- **GIVEN** the stacks `base` and `infra` are registered, and `base` holds a service from the `caddy` template
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `infra`, then fails at `base` with that error

#### Scenario: Disabled template service

- **GIVEN** the stack `base` holds a disabled service from the `autoheal` template and no other template service
- **WHEN** the user runs `holo docker up base`
- **THEN** holo deploys `base`, because `up` does not deploy the disabled service

#### Scenario: Edited template file

- **GIVEN** the user edited the body of `base/core/dockflare/compose.yml`, and its `# holo-template:` line names the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo refuses the stack

#### Scenario: Template service in infra

- **GIVEN** the registered stack `infra` holds `core/dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo deploys `infra`

#### Scenario: Config and down still work

- **GIVEN** the registered stack `base` holds `core/dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker config base`, then `holo docker down base`
- **THEN** `config` logs a warning that names `base/core/dockflare` and the infra stack, and validates the stack
- **AND** `down` runs `docker compose down` for `base`

#### Scenario: Access to a service of that stack

- **GIVEN** the registered stack `base` holds `core/dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker access dockflare --email user@example.com`
- **THEN** holo fails with that error, before it sends any request to Cloudflare or asks anything
