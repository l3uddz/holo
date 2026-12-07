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

### Requirement: Validate with config

`holo docker config` SHALL generate files, run `docker compose … config --quiet`, read the resolved config, validate `holo.networks` and network collisions, plan `.compose.auto.networks.yml` and `.compose.auto.ingress.yml`, and re-validate any written override before logging `configuration is valid`. Unreadable config or invalid `holo.networks` SHALL fail and clear stale overrides. `config` SHALL list no controller networks; only `up` does, and a failed listing SHALL fail `up`.

#### Scenario: Valid stack

- **WHEN** the user runs `holo docker config` on a valid stack
- **THEN** holo changes no container, image, or network, and logs `configuration is valid`

#### Scenario: Stack with link networks

- **GIVEN** stack `apps` has a service with `holo.networks: "postgres"` and no `holo.ingress`
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo writes `.compose.auto.networks.yml`, validates again with `-f .compose.auto.networks.yml`, and logs `configuration is valid`

#### Scenario: Failed discovery fails up on a controller stack

- **GIVEN** `infra` has `dockflare-cloudflared` with `holo.ingress.controller: tunnel`, and `docker network ls` fails during discovery
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo fails before `docker compose pull`, without recreating `dockflare-cloudflared`
- **AND** `holo docker config infra` runs no `docker network ls` and succeeds

### Requirement: Docker network

For stack `<stack>`, holo SHALL look for `<docker_network>_<stack>` by exact name in `docker network ls --format {{.Name}}`, never by pattern or ID prefix. When missing, holo SHALL create it with `docker network create --label holo.managed=true --label holo.stack=<stack> --label com.docker.compose.project=<project> <docker_network>_<stack>` (see Compose project label on stack networks). When `docker network ls` fails, holo SHALL fail without creating a network.

#### Scenario: First deploy of stack apps

- **GIVEN** `holo_apps` does not exist and `docker_network` is `holo`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network with `docker network create --label holo.managed=true --label holo.stack=apps --label com.docker.compose.project=apps holo_apps`

#### Scenario: Similar network name

- **GIVEN** a network `axb_apps` exists and `docker_network` is `a.b`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network `a.b_apps`

### Requirement: Tunnel network

When `.compose.auto.ingress.yml` for `<stack>` declares `<tunnel_network>_<stack>` for this stack's services, `up` SHALL create it when its exact name is missing from `docker network ls`, with `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=<stack> --label com.docker.compose.project=<project> <tunnel_network>_<stack>`. `up` SHALL NOT create another stack's network. `down` SHALL keep it.

#### Scenario: First routed deploy

- **GIVEN** `holo_apps` exists, `holo_tunnel_apps` does not, and one service in `apps` gets a public route
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=apps --label com.docker.compose.project=apps holo_tunnel_apps`

#### Scenario: Stack without routes

- **GIVEN** no service in `apps` joins the tunnel network
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network create` for `holo_tunnel_apps`

### Requirement: Direct network

When `.compose.auto.ingress.yml` for `<stack>` declares `<direct_network>_<stack>` for this stack's services, `up` SHALL create it when its exact name is missing from `docker network ls`, with `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=<stack> --label com.docker.compose.project=<project> <direct_network>_<stack>`, after any tunnel network. `up` SHALL NOT create another stack's network. `down` SHALL keep it.

#### Scenario: First direct deploy

- **GIVEN** `holo_media` exists, `holo_direct_media` does not, and one service in `media` gets a direct route
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=media --label com.docker.compose.project=media holo_direct_media`, before `docker compose pull`

#### Scenario: Shared name

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo fails before creating any network because `tunnel_network` and `direct_network` must be distinct

#### Scenario: Stack without direct routes

- **GIVEN** no service in `media` joins the direct network
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs no `docker network create` for `holo_direct_media`

### Requirement: Attach controllers live on up

Before `docker compose up -d`, `holo docker up` SHALL list controllers with `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.ID}}\t{{.Networks}}` once per kind with targets, and run `docker network connect` for each missing target. It SHALL skip a container whose network list is empty, `host`, `none`, or starts with `container:`. After `up -d`, even a failed one unless interrupted, it SHALL repeat the connect for its own controller kinds. These failures only warn.

#### Scenario: New routed stack attaches live to running or stopped cloudflared

- **GIVEN** `dockflare-cloudflared` exists (running or restarting) with `holo.ingress.controller=tunnel` on `holo_dockflare_egress`, and stack `apps` has a service with `holo.ingress: private` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_tunnel_apps` with `--internal`, runs `docker network connect holo_tunnel_apps <cloudflared-id>` before `docker compose up -d`, and does not recreate `dockflare-cloudflared`

#### Scenario: Controller stack after a new routed stack

- **GIVEN** `cloudflared` in `infra` is attached to `holo_tunnel_apps`, and the user then deploys a new routed stack `media`, which attaches it to `holo_tunnel_media`
- **WHEN** the user runs `holo docker up infra`
- **THEN** `infra/.compose.auto.ingress.yml` names no network for `cloudflared`, Compose keeps the same `cloudflared` container, and holo runs no `docker network connect` for it

#### Scenario: Recreated controller

- **GIVEN** registered stacks `apps` and `media` have `holo_tunnel_apps` and `holo_tunnel_media`, and `infra`'s `cloudflared` has no container
- **WHEN** the user runs `holo docker up infra`
- **THEN** after `docker compose up -d`, holo runs `docker network connect holo_tunnel_apps <id>` and `docker network connect holo_tunnel_media <id>` for the new container

#### Scenario: Controller recreated by a failed up

- **GIVEN** `holo_tunnel_apps` exists, and `docker compose up -d` in `infra` recreates `cloudflared` and then fails on another service
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo runs `docker network connect holo_tunnel_apps <id>` for the new container and then reports the failure of `up -d`

#### Scenario: Controller already attached or host-mode skipped

- **GIVEN** controller `c1` is already on `holo_tunnel_apps` and controller `c2` uses `host` network mode
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network connect` for `c1` or `c2` and logs no warning

#### Scenario: Connect fails

- **GIVEN** `docker network connect` fails for a controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns and still starts the stack

## ADDED Requirements

### Requirement: Controller attach targets

For each kind `<kind>`, `holo docker up` SHALL attach controllers to this stack's own ingress network of that kind when its services join it. When this stack declares a `<kind>` controller without `network_mode`, it SHALL also target each registered stack's network of that kind listed by `docker network ls --filter label=holo.managed=true --filter label=holo.ingress.network=<kind> --format {{.Name}}\t{{.Label "holo.stack"}}`. A failed listing SHALL fail `up` before `docker compose pull`.

#### Scenario: Unregistered stack's network

- **GIVEN** `infra` declares a tunnel controller, and `docker network ls` lists `holo_tunnel_apps` for registered stack `apps` and `holo_tunnel_old` for no registered stack
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo attaches controllers to `holo_tunnel_apps` only

### Requirement: Detach controllers from unregistered stacks

When the stack declares a `<kind>` controller without `network_mode`, `holo docker up` SHALL, before `docker compose up -d`, run `docker network disconnect <network> <id>` for each listed controller on a network of that listing whose `holo.stack` label names a stack that is not registered, unless that network is also one of its attach targets. It SHALL never detach a controller from any other network. A failed disconnect SHALL warn and not fail `up`.

#### Scenario: Removed stack's network

- **GIVEN** `infra` declares a tunnel controller `cf1` on `holo_dockflare_egress`, `holo_tunnel_apps` and `holo_tunnel_old`, and `old` is no longer registered
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo runs `docker network disconnect holo_tunnel_old cf1` before `docker compose up -d`, keeps the same `cf1` container, and leaves it on `holo_dockflare_egress` and `holo_tunnel_apps`

#### Scenario: Routed stack without a controller

- **GIVEN** stack `apps` has routes and declares no controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network disconnect`

#### Scenario: Registered stack under an earlier prefix

- **GIVEN** `infra` declares a tunnel controller `cf1` on `old_tunnel_apps`, which has the label `holo.stack=apps`, `apps` is registered, and `tunnel_network` is now `holo_tunnel`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo does not detach `cf1` from `old_tunnel_apps`

### Requirement: Compose project label on stack networks

When `holo docker up` creates a stack's default network or one of its own ingress networks, it SHALL add `--label com.docker.compose.project=<project>`, where `<project>` is the project name of the resolved configuration. When `up` skipped the host checks and has no project name, it SHALL leave that label out. Link networks SHALL get no project label. holo SHALL never change the labels of an existing network.

#### Scenario: Project label on a new stack network

- **GIVEN** stack `apps` resolves to the project `apps`, and `holo_apps` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** `holo_apps` gets the label `com.docker.compose.project=apps`

#### Scenario: Link network

- **GIVEN** a service of `apps` sets `holo.networks: "postgres"`, and `holo_link_postgres` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_link_postgres` without a `com.docker.compose.project` label
