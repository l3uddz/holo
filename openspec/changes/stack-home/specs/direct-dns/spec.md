# Spec Delta

## MODIFIED Requirements

### Requirement: Stacks that cannot be read

When the stack, or another registered stack, has no service, no base `compose.yml`, and no `core/` or `app/` folder, or cannot be read, holo SHALL delete no record for the stack. A link in `core` or `app` whose target cannot be read SHALL count as a stack that cannot be read. A registered stack with a `core/` or `app/` folder and no service SHALL count as a stack without services, not as one that cannot be read.

#### Scenario: Unreadable stack directory

- **GIVEN** the registered stack `b` has a service directory that holo may not enter, and a record with this stack's marker for a removed service
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes no record

#### Scenario: Link to a mount that is down

- **GIVEN** `app/plex` of this stack is a link to a directory on a mount that is not up, another service remains, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes no record

#### Scenario: Empty mount point

- **GIVEN** the registered stack `b` is an empty directory because its mount is not up, and a record with this stack's marker for a removed service `plex`, while `b` normally has `plex`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes no record

#### Scenario: Own stack is an empty mount point

- **GIVEN** the stack's directory is empty because its mount is not up, and records with this stack's marker point at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo deletes no record

#### Scenario: Another stack is new and empty

- **GIVEN** the registered stack `b` has only empty `core/` and `app/` folders, and a record with this stack's marker for a removed service `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record of `plex`
