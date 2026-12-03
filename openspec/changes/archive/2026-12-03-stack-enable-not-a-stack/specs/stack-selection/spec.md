## MODIFIED Requirements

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

