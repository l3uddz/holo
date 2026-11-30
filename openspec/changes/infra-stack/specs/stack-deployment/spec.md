## MODIFIED Requirements

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that stacks share `docker_network`, `tunnel_network`, and `direct_network`, so the name should be unique. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** the stack `home` has `web` and the registered stack `media` has `web`
- **WHEN** the user runs `holo docker up home`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys `home`

### Requirement: Up on a stack with no services

When a stack has the marker `.holo-stack` but no service directory and no base `compose.yml`, such as a new stack from `holo stack new`, `holo docker up` SHALL log a `note` line that the stack has no services and that `holo docker down <stack>` stops the containers of removed services, run no `docker` command, and exit with success. When it acts on several stacks, holo SHALL then go on with the next one. Any other stack SHALL deploy as before.

#### Scenario: Up on a new stack

- **GIVEN** the registered stack `media` holds only `.holo-stack`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo logs that `media` has no services, runs no `docker` command, and exits with success

#### Scenario: Empty directory or all services disabled

- **GIVEN** a registered stack whose directory is empty because its mount is down, or a registered stack whose services are all disabled
- **WHEN** the user runs `holo docker up` for it
- **THEN** holo runs `docker compose … up -d --remove-orphans` as for any stack

#### Scenario: Up on every stack with a new one

- **GIVEN** the registered stacks `edge`, with a service, and `media`, which holds only `.holo-stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `edge`, notes that `media` has no services, and exits with success

## ADDED Requirements

### Requirement: Infra template services stay in the infra stack

`holo docker up` SHALL refuse a stack other than `infra` with an enabled service from an infra template before any `docker` command, and `holo docker access` before any Cloudflare request or question. The error SHALL name each such service and the move: `holo docker down <stack>`, `holo stack new infra` unless registered, the folder into `infra`, then `holo docker up`. `config` SHALL warn, and `down` SHALL work as before.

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

#### Scenario: Access to a service of that stack

- **GIVEN** the registered stack `base` holds `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker access dockflare --email user@example.com`
- **THEN** holo fails with that error, before it sends any request to Cloudflare or asks anything
