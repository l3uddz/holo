## MODIFIED Requirements

### Requirement: Auto-remove containers during restore

If any container selected to stop, including a namespace dependent, has Docker auto-remove (`--rm`) enabled or is paused, holo SHALL name it and fail after unpacking and before stopping a container or swapping folders. holo SHALL remove the unpacked copy. A dry run SHALL end with the same error.

#### Scenario: Restore with a container that Docker removes on stop

- **GIVEN** `job` runs with `--rm` and binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo unpacks the archive, names `job` in the error, removes the unpacked copy, and leaves `/opt/plex` and its containers alone

#### Scenario: Restore with a paused container

- **GIVEN** the paused container `worker` binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo names `worker` in the error, and leaves `/opt/plex` and its containers alone

