## MODIFIED Requirements

### Requirement: A service directory without its compose.yml

A visible directory in the root of a stack SHALL count as a service directory for the DNS records also when it holds no `compose.yml`, such as while it is being restored. holo SHALL keep the record of a service with such a directory in this stack, with an `info` line, or in another registered stack.

#### Scenario: Own directory being restored

- **GIVEN** a record with this stack's marker for `plex`, and `plex` exists without its `compose.yml`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record, and logs that the service directory has no `compose.yml`

#### Scenario: Directory in another stack being restored

- **GIVEN** a record with this stack's marker for `plex`, which this stack no longer has, and the registered stack `b` has `plex` without its `compose.yml`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo keeps the record

### Requirement: Stacks that cannot be read

When the stack, or another registered stack, has no visible directory, no base `compose.yml`, and no `.holo-stack` marker, or cannot be read, holo SHALL delete no record for the stack. A link in the stack root whose target cannot be read SHALL count as a stack that cannot be read. The stack, or a registered stack, with the marker and no service SHALL count as a stack without services, not as one that cannot be read.

#### Scenario: Unreadable stack directory

- **GIVEN** the registered stack `b` has a service directory that holo may not enter, and a record with this stack's marker for a removed service
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes no record

#### Scenario: Link to a mount that is down

- **GIVEN** `plex` of this stack is a link to a directory on a mount that is not up, another service remains, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes no record

#### Scenario: Empty mount point

- **GIVEN** the registered stack `b` is an empty directory because its mount is not up, and a record with this stack's marker for a removed service `plex`, while `b` normally has `plex`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes no record

#### Scenario: Own stack is an empty mount point

- **GIVEN** the stack's directory is empty because its mount is not up, and records with this stack's marker point at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo deletes no record

#### Scenario: Own stack without services

- **GIVEN** the stack keeps its `.holo-stack` marker, all its service directories were removed, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops the stack, then deletes the record of `plex`

#### Scenario: Another stack is new and empty

- **GIVEN** the registered stack `b` holds only `.holo-stack`, and a record with this stack's marker for a removed service `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes the record of `plex`
