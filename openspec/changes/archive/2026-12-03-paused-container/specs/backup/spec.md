## MODIFIED Requirements

### Requirement: Stop per app

Without a snapshot, holo SHALL stop, archive and restart one app at a time. It SHALL stop running containers with writable binds in the app folder, except those with `holo.backup.stop: "false"`, and their namespace dependents. It SHALL start providers first. Container discovery or stop failures SHALL fail the affected app. holo SHALL try the remaining apps.

A selected container that uses `--rm` or is paused SHALL fail the app before any stop, also in a dry run.

#### Scenario: Stop and start

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo runs `docker stop` for `plex`, writes `apps/plex.tar.zst`, runs `docker start` for `plex`, and records the mode `stopped`

#### Scenario: Stop and start under the step

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** holo backs up `plex`
- **THEN** it logs `→ archiving plex (stopped)`, then the `stopping` and `starting` detail lines under it, then `✓ archived plex (<size>)`

#### Scenario: Shared network namespace

- **GIVEN** the container `vpn` binds `/opt/vpn` and the container `client` uses `network_mode: service:vpn`
- **WHEN** holo backs up `vpn` without a snapshot
- **THEN** holo stops `client`, then `vpn`, and after the archive starts `vpn`, then `client`

#### Scenario: Container that never stops

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has the label `holo.backup.stop: "false"`
- **WHEN** holo backs up `plex` without a snapshot
- **THEN** holo doesn't stop `tunnel`

#### Scenario: Docker removes a selected container when it stops

- **GIVEN** `job` runs with `--rm` and has a writable bind in `plex`, and another app can be archived
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `job`, fails `plex` at the `stop` stage without stopping any of its containers, archives the other app, and exits with 1

#### Scenario: Paused container

- **GIVEN** the paused container `worker` has a writable bind in `plex`, and another app can be archived
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `worker`, says that Docker resumes a paused container to stop it, fails `plex` without stopping any of its containers, archives the other app, and exits with 1

