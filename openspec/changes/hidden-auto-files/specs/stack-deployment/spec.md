# Spec Delta

## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services and no containers yet, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker network ls --format {{.Name}}`
  6. `docker network create --label holo.managed=true holo`
  7. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml pull`
  8. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  9. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** holo never runs `docker image prune`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before `docker compose … pull`

### Requirement: Validate the ingress file

When `holo docker config` writes `.compose.auto.ingress.yml` from the resolved configuration, it SHALL run `docker compose … config --quiet` once more with that file, before it logs `configuration is valid`.

#### Scenario: Stack with a tunnel route

- **GIVEN** a stack where one service asks for a public route and `public_domain` is set
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs, in this order:
  1. `docker compose -f .compose.auto.yml --profile * config --services`
  2. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --quiet`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml config --quiet`

### Requirement: Tunnel routes on up

`holo docker up` SHALL write the ingress file from the resolved configuration that it reads to prepare the host, before it checks the networks. When that configuration cannot be read, holo SHALL deploy without routes, as with the other host checks. When holo wrote the ingress file, `up` SHALL run every later Compose command with it.

#### Scenario: Deploy with a route

- **GIVEN** a stack where one service asks for a public route, `public_domain` is set, and the networks `holo` and `holo_tunnel` exist
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull` and then `up -d --remove-orphans` with the same files

### Requirement: Generated files after a refused project

When the project folder check of `up` or `down` refuses the stack, the stack's generated files under the hidden and former names SHALL be as they were before the command. holo SHALL put back each file it changed or removed and remove each file it created. When holo can't put a file back, it SHALL warn and still fail with the refusal.

#### Scenario: A refusal leaves the generated files

- **GIVEN** the stack folder holds `.compose.auto.yml`, `.compose.auto.labels.yml` and `.compose.auto.ingress.yml`, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the three files hold the same bytes as before

#### Scenario: A refusal leaves no new generated file

- **GIVEN** the stack folder holds no generated file, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the stack folder still holds no generated file

#### Scenario: A refusal restores files removed during migration

- **GIVEN** the stack holds regular files under the former generated names, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, restores the three former files with their original bytes, and removes any hidden generated files it created

### Requirement: Generate line

holo SHALL log `generated .compose.auto.yml for network <network> with <n> service(s)` as a finished step:
- for `holo docker config`, right after it writes the files;
- for `holo docker up`, once the project folder check passes or holo skips the host checks, and never when the check refuses the stack.

`holo docker down` and `holo docker access` SHALL log the line only at debug level. The `up` inside `holo docker access` logs it like any `up`.

#### Scenario: Refused up

- **GIVEN** a container of the stack's project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails and does not log the generate line

#### Scenario: Down

- **WHEN** the user runs `holo docker down`
- **THEN** holo logs `stack is down` without the generate line
- **AND** with `-v`, holo logs the generate line as a debug line

#### Scenario: Up and config

- **WHEN** the user runs `holo docker up` or `holo docker config` on a stack without a clash
- **THEN** holo logs the generate line
