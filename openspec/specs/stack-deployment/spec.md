# stack-deployment Specification

## Purpose

Define what `holo docker up`, `down`, and `config` do to the host and to Docker, in which order, and how they keep secrets out of holo's output.

## Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and prune unused images, in that order. It SHALL stop at the first failure. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services, no `GHCR_TOKEN`, and no `holo` network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker compose -f compose.auto.yml --profile * config --services`
  2. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  3. `docker network ls --format {{.Name}}`
  4. `docker network create --label holo.managed=true holo`
  5. `docker compose -f compose.auto.yml -f compose.auto.labels.yml pull`
  6. `docker compose -f compose.auto.yml -f compose.auto.labels.yml up -d --remove-orphans`
  7. `docker image prune -a -f`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

### Requirement: Host checks are optional on up

When `up` cannot read the resolved configuration in step 2, holo SHALL warn, skip the network check and the bind-mount paths, and continue with step 3. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

#### Scenario: Configuration cannot be read

- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo warns that it skips the host checks, and still creates the network, pulls, and starts the stack

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, then run `docker compose … down --remove-orphans`. It SHALL keep the `docker_network` network, because other stacks and containers may use it.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network` command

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

When `GHCR_TOKEN` is set in the stack's `.env` or the environment, `up` SHALL run `docker login ghcr.io -u <user> --password-stdin` with the token on stdin, never as an argument. For `GHCR_TOKEN` and `GHCR_USER`, a non-empty `.env` value SHALL win over the environment. Without `GHCR_USER`, the user SHALL be the current OS user, and if that is unknown holo SHALL fail. Without a token, holo SHALL skip the login.

#### Scenario: Token in the stack's .env

- **GIVEN** the stack's `.env` holds `GHCR_USER=someone` and `GHCR_TOKEN=<token>`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the token on stdin
- **AND** the token appears in no argument, log line, or error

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
