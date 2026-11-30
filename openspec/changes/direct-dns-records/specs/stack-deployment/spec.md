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

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before `docker compose … pull`

### Requirement: Host checks are optional on up

When `up` cannot read the resolved configuration, holo SHALL warn, skip the network check, the bind-mount paths, and the DNS records, and continue with the GHCR login. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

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
