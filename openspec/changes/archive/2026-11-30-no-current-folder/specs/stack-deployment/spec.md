# Spec Delta

## MODIFIED Requirements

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
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs `docker context inspect` once for each stack

### Requirement: Up on a stack with no services

When a stack has a `core/` or `app/` folder but no service directory and no base `compose.yml`, such as a new stack from `holo stack new`, `holo docker up` SHALL log a `note` line that the stack has no services and that `holo docker down <stack>` stops the containers of removed services, run no `docker` command, and exit with success. When it acts on several stacks, holo SHALL then go on with the next one. Any other stack SHALL deploy as before.

#### Scenario: Up on a new stack

- **GIVEN** the registered stack `media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker up media`
- **THEN** holo logs that `media` has no services, runs no `docker` command, and exits with success

#### Scenario: Empty directory or all services disabled

- **GIVEN** a registered stack whose directory is empty because its mount is down, or a registered stack whose services are all disabled
- **WHEN** the user runs `holo docker up` for it
- **THEN** holo runs `docker compose … up -d --remove-orphans` as for any stack

#### Scenario: Up on every stack with a new one

- **GIVEN** the registered stacks `edge`, with a service, and `media`, with empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `edge`, notes that `media` has no services, and exits with success

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that stacks share `docker_network`, `tunnel_network`, and `direct_network`, so the name should be unique. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** the stack `home` has `app/web` and the registered stack `media` has `app/web`
- **WHEN** the user runs `holo docker up home`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys `home`
