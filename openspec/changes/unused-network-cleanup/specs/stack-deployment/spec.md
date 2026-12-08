## ADDED Requirements

### Requirement: Unused network candidates

After `holo docker up` or `holo docker down` has acted on every selected stack without a failure, holo SHALL list the networks labelled `holo.managed=true` once. A candidate SHALL be a link network (`holo.link`), or the default or ingress network of a stack that is not registered (`holo.stack`), whose name is exactly the one holo gives it from those labels and the network preferences. A disabled stack SHALL count as registered.

#### Scenario: One listing

- **WHEN** the user runs `holo docker up apps media`
- **THEN** holo runs `docker network ls --filter label=holo.managed=true --format {{.Name}}\t{{.Label "holo.stack"}}\t{{.Label "holo.ingress.network"}}\t{{.Label "holo.link"}}` once, after both stacks are up

#### Scenario: Names holo gives

- **GIVEN** `docker_network` is `holo`, `tunnel_network` is `holo_tunnel`, `direct_network` is `holo_direct`, and `media` is not registered
- **WHEN** holo looks for candidates
- **THEN** `holo_link_postgres` with `holo.link=postgres`, `holo_media` with `holo.stack=media`, `holo_tunnel_media` with `holo.stack=media` and `holo.ingress.network=tunnel`, and `holo_direct_media` with `holo.stack=media` and `holo.ingress.network=direct` are candidates

#### Scenario: Name that holo would not give

- **GIVEN** `docker_network` is `holo`, and a network `old_link_postgres` carries `holo.managed=true` and `holo.link=postgres`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network rm` for `old_link_postgres`

#### Scenario: Registered stack is down

- **GIVEN** `apps` is registered and down, and its network `holo_apps` has no container
- **WHEN** the user runs `holo docker down apps`
- **THEN** holo runs no `docker network rm` for `holo_apps`

#### Scenario: A stack fails

- **GIVEN** `holo docker up` fails for a selected stack
- **WHEN** the command ends
- **THEN** holo lists and removes no networks

### Requirement: Remove unused networks

When there is a candidate, holo SHALL run `docker ps -a --format {{.Networks}}` once. It SHALL remove each candidate that no container uses, in any state, with `docker network rm <network>`, and log `removing unused docker network <network>` for it. When a listing or a removal fails, holo SHALL warn and go on, and the command SHALL still succeed.

#### Scenario: Last service leaves a link

- **GIVEN** `docker_network` is `holo`, a network `holo_link_postgres` with the labels `holo.managed=true` and `holo.link=postgres`, and no container on it
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network rm holo_link_postgres` after the stack is up, and logs `removing unused docker network holo_link_postgres`

#### Scenario: Link still in use

- **GIVEN** a network `holo_link_postgres` with the labels `holo.managed=true` and `holo.link=postgres`, and a stopped container on it
- **WHEN** the user runs `holo docker down apps`
- **THEN** holo runs no `docker network rm` for `holo_link_postgres`

#### Scenario: Networks of a removed stack

- **GIVEN** `media` is no longer registered, and the networks `holo_media` and `holo_tunnel_media` carry `holo.managed=true` and `holo.stack=media`, with `holo.ingress.network=tunnel` on the second
- **WHEN** the user runs `holo docker up infra`, which detaches the tunnel controller from `holo_tunnel_media`
- **THEN** holo removes both networks once no container uses them

#### Scenario: Removal fails

- **GIVEN** an unused link network that `docker network rm` refuses to remove
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns that it could not remove the network, and exits with success

## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR when the stack needs it, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a registered stack `stack` with enabled services and no containers yet, a service image from `ghcr.io`, no `GHCR_TOKEN`, no `docker_gid`, and no `holo_stack` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.next.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json`
  6. `docker network ls --format {{.Name}}`
  7. `docker network create --label holo.managed=true --label holo.stack=stack --label com.docker.compose.project=stack holo_stack`
  8. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml pull`
  9. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  10. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans`
  11. `docker network ls --filter label=holo.managed=true --format {{.Name}}\t{{.Label "holo.stack"}}\t{{.Label "holo.ingress.network"}}\t{{.Label "holo.link"}}`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** holo never runs `docker image prune`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route and a service image from `ghcr.io`, both the Cloudflare and GHCR tokens, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before the GHCR login and `docker compose … pull`

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, read the resolved configuration with `docker compose … config --format json` for the project folder check, then run `docker compose … down --remove-orphans`. When it manages DNS records, it SHALL first run `docker compose … --profile * config --format json`, and write no ingress file. It SHALL keep the stack's own default and ingress networks, because a controller may still be attached to its ingress networks.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network create`, `connect`, `disconnect` or `rm` for the stack's own networks

#### Scenario: Down without DNS records

- **GIVEN** `public_ip` is not set
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs one `docker compose … config --format json`, without `--profile *`, and the `docker ps` of the project folder check before `docker compose … down`
