# Delta: stack-deployment

## MODIFIED Requirements

### Requirement: Attach controllers live on up

Before `docker compose up -d`, `holo docker up` SHALL list controllers with `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.Names}}\t{{.Networks}}` once per kind with targets, and run `docker network connect` for each missing target. It SHALL skip a container whose network list is empty, `host`, `none`, or starts with `container:`. After `up -d`, even a failed one unless interrupted, it SHALL repeat the connect for its own controller kinds. These failures only warn.

#### Scenario: New routed stack attaches live to running or stopped cloudflared

- **GIVEN** `dockflare-cloudflared` exists (running or restarting) with `holo.ingress.controller=tunnel` on `holo_dockflare_egress`, and stack `apps` has a service with `holo.ingress: private` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_tunnel_apps` with `--internal`, runs `docker network connect holo_tunnel_apps <cloudflared-name>` before `docker compose up -d`, and does not recreate `dockflare-cloudflared`

#### Scenario: Controller stack after a new routed stack

- **GIVEN** `infra` was last deployed by a holo that writes no controller networks, `cloudflared` in `infra` is attached to `holo_tunnel_apps`, and the user then deploys a new routed stack `media`, which attaches it to `holo_tunnel_media`
- **WHEN** the user runs `holo docker up infra`
- **THEN** `infra/.compose.auto.ingress.yml` names no network for `cloudflared`, Compose keeps the same `cloudflared` container, and holo runs no `docker network connect` for it

#### Scenario: Recreated controller

- **GIVEN** registered stacks `apps` and `media` have `holo_tunnel_apps` and `holo_tunnel_media`, and `infra`'s `cloudflared` has no container
- **WHEN** the user runs `holo docker up infra`
- **THEN** after `docker compose up -d`, holo runs `docker network connect holo_tunnel_apps <name>` and `docker network connect holo_tunnel_media <name>` for the new container

#### Scenario: Controller recreated by a failed up

- **GIVEN** `holo_tunnel_apps` exists, and `docker compose up -d` in `infra` recreates `cloudflared` and then fails on another service
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo runs `docker network connect holo_tunnel_apps <name>` for the new container and then reports the failure of `up -d`

#### Scenario: Controller already attached or host-mode skipped

- **GIVEN** controller `c1` is already on `holo_tunnel_apps` and controller `c2` uses `host` network mode
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network connect` for `c1` or `c2` and logs no warning

#### Scenario: Connect fails

- **GIVEN** `docker network connect` fails for a controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns and still starts the stack

### Requirement: Detach controllers from unregistered stacks

When the stack declares a `<kind>` controller without `network_mode`, `holo docker up` SHALL, before `docker compose up -d`, run `docker network disconnect <network> <name>` for each listed controller on a network of that listing whose `holo.stack` label names a stack that is not registered, unless that network is also one of its attach targets. It SHALL never detach a controller from any other network. A failed disconnect SHALL warn and not fail `up`.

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

## ADDED Requirements

### Requirement: Controller attach and detach notes

After each successful `docker network connect` of a controller, `holo docker up` SHALL log the note `attached <kind> controller <name> to <network>`. After each successful `docker network disconnect`, it SHALL log the note `detached <kind> controller <name> from <network>`. `<name>` is the container name from the controller listing. A failed connect or disconnect SHALL log only its warning.

#### Scenario: Attach note

- **GIVEN** registered stack `apps` has `holo_tunnel_apps`, and `infra` declares tunnel controller `dockflare-cloudflared`, which is not on it
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo logs `attached tunnel controller dockflare-cloudflared to holo_tunnel_apps`

#### Scenario: Detach note

- **GIVEN** `infra` declares tunnel controller `dockflare-cloudflared` on `holo_tunnel_old`, and `old` is no longer registered
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo logs `detached tunnel controller dockflare-cloudflared from holo_tunnel_old`
