## ADDED Requirements

### Requirement: Toggle a service of a disabled stack

When the stack of the service is disabled, `holo docker enable` and `holo docker disable` SHALL still change the service. After a change, holo SHALL say that the stack is disabled and to run `holo stack enable <stack>`, then `holo docker up <stack>`. When nothing changes, holo SHALL also note that the stack is disabled.

#### Scenario: Service of a disabled stack

- **GIVEN** the registered stack `media` is disabled and has `plex`
- **WHEN** the user runs `holo docker disable plex`
- **THEN** `plex/.disabled` exists, and holo logs that `media` is disabled and to run `holo stack enable media`, then `holo docker up media`

#### Scenario: Already in that state

- **GIVEN** the disabled stack `media` whose service `plex` is disabled
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo notes that `media/plex` is already disabled and that `media` is disabled

## MODIFIED Requirements

### Requirement: List services

`holo docker ls` SHALL print one line for each service on stdout, sorted by the byte order of its Compose path `<name>/compose.yml`, with its state `enabled` or `disabled` padded to a fixed width, followed by the service id. A service of a disabled stack SHALL show as `disabled`.

#### Scenario: Mixed states

- **GIVEN** the services `redis` and `plex`, where `plex` is disabled
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout is:

  ```text
  disabled  plex
  enabled   redis
  ```
