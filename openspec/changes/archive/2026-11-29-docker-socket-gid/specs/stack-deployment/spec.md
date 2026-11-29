## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and prune unused images, in that order. It SHALL stop at the first failure of these steps. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f compose.auto.yml --profile * config --services`
  3. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  4. `docker network ls --format {{.Name}}`
  5. `docker network create --label holo.managed=true holo`
  6. `docker compose -f compose.auto.yml -f compose.auto.labels.yml pull`
  7. `docker compose -f compose.auto.yml -f compose.auto.labels.yml up -d --remove-orphans`
  8. `docker image prune -a -f`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

## ADDED Requirements

### Requirement: Docker socket GID

Before `up`, `down`, or `config` runs Compose for a stack, and only while `docker_gid` is unset, holo SHALL run `docker context inspect --format {{.Endpoints.docker.Host}}`. holo SHALL pass the socket's group ID as `HOLO_DOCKER_GID` to its `docker` commands for that stack only when four things hold:
- the output is `unix://<path>`;
- `<path>` is the same socket file as `/var/run/docker.sock`;
- it is owned by uid 0;
- its group may read and write it.

#### Scenario: Default rootful socket

- **GIVEN** `docker_gid` is unset, and the endpoint is `unix:///var/run/docker.sock`, a socket owned by `root:docker` with mode 660 and the GID 989
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs with `HOLO_DOCKER_GID=989`

#### Scenario: Same socket through another path

- **GIVEN** `/var/run` is a link to `/run`, and the endpoint is `unix:///run/docker.sock`
- **WHEN** the user runs `holo docker config`
- **THEN** holo treats it as `/var/run/docker.sock` and passes its GID

#### Scenario: Other socket

- **GIVEN** `docker_gid` is unset, and the endpoint is a root-owned socket at another path
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`, because the template mounts `/var/run/docker.sock`

#### Scenario: Preference or environment set

- **GIVEN** `docker_gid` is `1001`, or `HOLO_DOCKER_GID` is `1001` in holo's environment
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker context inspect`, and `docker` runs with `HOLO_DOCKER_GID=1001`

#### Scenario: Remote endpoint

- **GIVEN** `DOCKER_HOST` is `ssh://admin@192.0.2.1` and `docker_gid` is unset
- **WHEN** the user runs `holo docker config -vv`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`, and no log line contains `admin` or `192.0.2.1`

#### Scenario: Socket its group cannot use

- **GIVEN** the endpoint is `/var/run/docker.sock`, owned by root with mode 600, or owned by the user who runs holo, as with rootless Docker
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`

#### Scenario: Inspect fails

- **GIVEN** `docker_gid` is unset, `docker context inspect` fails, and no service uses `HOLO_DOCKER_GID`
- **WHEN** the user runs `holo docker up`
- **THEN** holo continues without `HOLO_DOCKER_GID`, and runs the later steps as before

#### Scenario: Every stack is checked

- **GIVEN** two registered stacks and `docker_gid` unset
- **WHEN** the user runs `holo docker config --all`
- **THEN** holo runs `docker context inspect` once for each stack
