## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, setup check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services and no containers yet, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.next.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker ps -a --no-trunc --filter label=holo.managed=true --format {{.ID}}\t{{.Label "com.docker.compose.project"}}\t{{.Label "com.docker.compose.oneoff"}}\t{{.Label "holo.namespace"}}\t{{.Label "com.docker.compose.project.working_dir"}}`
  6. `docker network ls --format {{.Name}}`
  7. `docker network create --label holo.managed=true holo`
  8. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml pull`
  9. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  10. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** holo never runs `docker image prune`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route, both the Cloudflare and GHCR tokens, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before the GHCR login and `docker compose … pull`
