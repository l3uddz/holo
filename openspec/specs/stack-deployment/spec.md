# stack-deployment Specification

## Purpose

Define what `holo docker up`, `down`, and `config` do to the host and to Docker, in which order, and how they keep secrets out of holo's output.

## Requirements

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

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before `docker compose … pull`

### Requirement: Docker output on stderr

holo SHALL send the output of the `docker` commands it runs to deploy, stop or check a stack to stderr, so that stdout holds only command results.

#### Scenario: Image prune output

- **GIVEN** `docker image prune` prints `Total reclaimed space: 0B`
- **WHEN** the user runs `holo docker up`
- **THEN** the line appears on stderr, and stdout stays empty

### Requirement: Host checks are optional on up

When `up` cannot read the resolved configuration, holo SHALL warn, skip the network check, the bind-mount paths, and the DNS records, and continue with the network. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

#### Scenario: Configuration cannot be read

- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo warns that it skips the host checks, sends no Cloudflare request, and still creates the network, pulls, and starts the stack

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, then run `docker compose … down --remove-orphans`. When it manages DNS records, it SHALL first run `docker compose … --profile * config --format json`, and write no ingress file. It SHALL keep the `docker_network` network, because other stacks and containers may use it.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network` command

#### Scenario: Down without DNS records

- **GIVEN** `public_ip` is not set
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs the same `docker` commands as before, and no `docker compose … config --format json`

### Requirement: Validate with config

`holo docker config` SHALL generate the Compose files, then run `docker compose … config --quiet`, then read the resolved configuration and check the base file's default network. It SHALL log `configuration is valid` when every check passes. Unlike `up`, a failure to read the resolved configuration SHALL be an error. holo SHALL pass Compose's own error messages through, so the user can fix them.

#### Scenario: Valid stack

- **WHEN** the user runs `holo docker config` on a valid stack
- **THEN** holo changes no container, image, or network, and logs `configuration is valid`

### Requirement: Docker network

holo SHALL look for a network whose name is exactly `docker_network`, from the output of `docker network ls --format {{.Name}}`, and SHALL never match by pattern or by ID prefix. When the network is missing, holo SHALL create it with `docker network create --label holo.managed=true <name>`. When `docker network ls` fails, for example because Docker is unreachable, holo SHALL fail without creating a network.

#### Scenario: Similar network name

- **GIVEN** a network `axb` exists and `docker_network` is `a.b`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates the network `a.b`

### Requirement: Bind-mount paths

Before `up`, holo SHALL create each missing bind-mount source of the resolved configuration that lies strictly inside `data_dir`. A source whose last path part contains a `.` SHALL count as a file, so holo creates only its parent directory. holo SHALL leave alone every path that already exists, including files, sockets, and broken symlinks, and every path outside `data_dir`.

#### Scenario: Paths inside and outside the data directory

- **GIVEN** the default `data_dir` `/opt` and bind sources `/opt/app/config`, `/opt/app/app.conf`, and `/srv/other`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates `/opt/app/config` and `/opt/app`, and does not create `/srv/other`

### Requirement: GHCR login

When `GHCR_TOKEN` is set in the environment, with `holo env` or in the stack's `.env`, `up` SHALL run `docker login ghcr.io -u <user> --password-stdin` with the token on stdin. For both names, holo SHALL take the first non-empty value from the environment, then `holo env`, then `.env`. Without `GHCR_USER`, the user SHALL be the current OS user; if that is unknown, holo SHALL fail. Logs and errors SHALL show the user masked. Without a token, holo SHALL skip the login.

#### Scenario: Token in the stack's .env

- **GIVEN** the stack's `.env` holds `GHCR_USER=someone` and `GHCR_TOKEN=<token>`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the token on stdin
- **AND** the token appears in no argument, log line, or error
- **AND** holo logs the user masked, as `logging in to ghcr.io as ********`

#### Scenario: Token stored with holo env

- **GIVEN** `holo env set GHCR_TOKEN <token>` and `holo env set GHCR_USER someone` ran, and the stack's `.env` holds another `GHCR_TOKEN`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the stored token on stdin

### Requirement: Secrets stay out of the output

holo SHALL never print or log the output of `docker compose config --format json` or of the service listing, and SHALL discard their stderr, because they can hold resolved secrets. It SHALL not include such output in errors. It SHALL skip a `.env` line that it cannot parse, warn only with the number of skipped lines, and never show the line.

#### Scenario: Secret in the resolved configuration

- **GIVEN** the resolved configuration holds a secret value
- **WHEN** the user runs `holo -vv docker up`
- **THEN** the secret appears nowhere on stdout or stderr

#### Scenario: Unparsable .env line

- **GIVEN** the stack's `.env` holds a line that cannot be parsed
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it ignored 1 line, without showing it

### Requirement: Validate the ingress file

When `holo docker config` writes `compose.auto.ingress.yml` from the resolved configuration, it SHALL run `docker compose … config --quiet` once more with that file, before it logs `configuration is valid`.

#### Scenario: Stack with a tunnel route

- **GIVEN** a stack where one service asks for a public route and `public_domain` is set
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs, in this order:
  1. `docker compose -f compose.auto.yml --profile * config --services`
  2. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --quiet`
  3. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  4. `docker compose -f compose.auto.yml -f compose.auto.labels.yml -f compose.auto.ingress.yml config --quiet`

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that stacks share `docker_network`, `tunnel_network`, and `direct_network`, so the name should be unique. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** this stack has `app/web` and the registered stack `media` has `app/web`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys the stack

### Requirement: Tunnel routes on up

`holo docker up` SHALL write the ingress file from the resolved configuration that it reads to prepare the host, before it checks the networks. When that configuration cannot be read, holo SHALL deploy without routes, as with the other host checks. When holo wrote the ingress file, `up` SHALL run every later Compose command with it.

#### Scenario: Deploy with a route

- **GIVEN** a stack where one service asks for a public route, `public_domain` is set, and the networks `holo` and `holo_tunnel` exist
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose -f compose.auto.yml -f compose.auto.labels.yml -f compose.auto.ingress.yml pull` and then `up -d --remove-orphans` with the same files

### Requirement: Tunnel network

When the ingress file declares `tunnel_network`, `up` SHALL look for a network whose name is exactly that, in the same `docker network ls --format {{.Name}}` output that it reads for `docker_network`. When it is missing, holo SHALL create it with `docker network create --label holo.managed=true <name>`. `down` SHALL keep it. When the file declares no tunnel network, holo SHALL never create it.

#### Scenario: First routed deploy

- **GIVEN** the network `holo` exists, `holo_tunnel` does not, and one service gets a route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --label holo.managed=true holo_tunnel`

#### Scenario: Stack without routes

- **GIVEN** no service joins the tunnel network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker network create` for `holo_tunnel`

### Requirement: Variables set in two places

`holo docker up` and `holo docker config` SHALL warn once for each variable that `holo env` stores and the stack's `.env` also sets. The warning SHALL name the variable, the `.env` file, and the source `docker compose` uses: the environment when it sets the name, else `holo env`. It SHALL show no value. `config` SHALL read `.env` only when variables are stored, and only warn when it cannot read it.

#### Scenario: Token in both places

- **GIVEN** `holo env` stores `TUNNEL_TOKEN` and the stack's `.env` sets `TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that `TUNNEL_TOKEN` is set by `holo env` and in `.env`, and that `holo env` wins
- **AND** neither value appears in the output

#### Scenario: The environment also sets it

- **GIVEN** the same variables, and `TUNNEL_TOKEN=other` in holo's environment
- **WHEN** the user runs `holo docker config`
- **THEN** the warning says that the environment's value wins

#### Scenario: Down reads no .env

- **WHEN** the user runs `holo docker down`
- **THEN** holo neither reads the stack's `.env` nor warns about it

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

### Requirement: Direct network

When the ingress file declares `direct_network`, `up` SHALL look for a network whose name is exactly that, in the same `docker network ls --format {{.Name}}` output that it reads for `docker_network`, and create it when it is missing with `docker network create --label holo.managed=true <name>`, after the tunnel network. holo SHALL create a name only once when two preferences share it. `down` SHALL keep the network. When the file declares no direct network, holo SHALL never create it.

#### Scenario: First direct deploy

- **GIVEN** the network `holo` exists, `holo_direct` does not, and one service gets a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --label holo.managed=true holo_direct`, before `docker compose pull`

#### Scenario: Shared name

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`, it does not exist, and the stack has a public and a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network create --label holo.managed=true holo_edge` once

#### Scenario: Stack without direct routes

- **GIVEN** no service joins the direct network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker network create` for `holo_direct`
