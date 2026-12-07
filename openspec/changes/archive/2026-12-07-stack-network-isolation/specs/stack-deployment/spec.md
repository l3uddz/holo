## ADDED Requirements

### Requirement: Link networks on up

When `.compose.auto.networks.yml` declares link networks, `holo docker up` SHALL check each `<docker_network>_link_<name>` in the same `docker network ls --format {{.Name}}` output it reads for the stack default network, and create each missing one with `docker network create --internal --label holo.managed=true --label holo.link=<name> <docker_network>_link_<name>`. `holo docker down` SHALL keep every link network.

#### Scenario: First deploy with a link network

- **GIVEN** stack `apps` has a service with `holo.networks: "postgres"`, `holo_apps` exists, and `holo_link_postgres` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network create --internal --label holo.managed=true --label holo.link=postgres holo_link_postgres` before `docker compose pull`
- **AND** `holo docker down apps` runs no `docker network` command

### Requirement: Network name collisions

Before writing overrides for a stack, holo SHALL require `docker_network`, `tunnel_network`, and `direct_network` to be pairwise distinct, and SHALL refuse any collision in either direction between any network derived by this stack (default, tunnel, direct, link) and any other registered stack's derived names, `<docker_network>_link_*`, bare `tunnel_network`/`direct_network`, or managed template networks.

#### Scenario: Stack name collides with another stack's tunnel network

- **GIVEN** the default `docker_network` (`holo`) and `tunnel_network` (`holo_tunnel`), and registered stacks `apps` and `tunnel_apps`
- **WHEN** the user runs `holo docker config apps` or `holo docker up tunnel_apps`
- **THEN** holo fails with an error naming `holo_tunnel_apps` and refuses to deploy

#### Scenario: Stack name collides with link network namespace

- **GIVEN** default `docker_network` (`holo`) and registered stack `link_postgres`
- **WHEN** the user runs `holo docker config link_postgres`
- **THEN** holo fails with an error naming `holo_link_postgres`

#### Scenario: Equal network prefixes refused

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo fails with an error saying `docker_network`, `tunnel_network`, and `direct_network` must be distinct

### Requirement: Attach controllers live on up

When `holo docker up` uses this stack's per-stack ingress network `<net>` of kind `<kind>`, holo SHALL, after creating `<net>` and before `docker compose up -d`, list controller containers with `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.ID}}\t{{.Networks}}`. For each container not using `host`, `none`, or `container:` network mode and not already on `<net>`, holo SHALL run `docker network connect <net> <id>`. Errors SHALL warn and SHALL NOT fail `up`.

#### Scenario: New routed stack attaches live to running or stopped cloudflared

- **GIVEN** `dockflare-cloudflared` exists (running or restarting) with `holo.ingress.controller=tunnel` on `holo_dockflare_egress`, and stack `apps` has a service with `holo.ingress: private` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_tunnel_apps` with `--internal`, runs `docker network connect holo_tunnel_apps <cloudflared-id>` before `docker compose up -d`, and does not recreate `dockflare-cloudflared`

#### Scenario: Controller already attached or host-mode skipped

- **GIVEN** controller `c1` is already on `holo_tunnel_apps` and controller `c2` uses `host` network mode
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network connect` for `c1` or `c2` and logs no warning

#### Scenario: Connect fails

- **GIVEN** `docker network connect` fails for a controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns and still starts the stack

### Requirement: Outdated managed Caddy template warning

When `holo docker up` or `holo docker config` runs on a stack containing a managed Caddy template file below version 7, holo SHALL warn that Caddy needs template version 7 (for its egress network now that direct networks are `--internal`) and suggest moving local edits to `compose.local.yml` and running `holo update --force`.

#### Scenario: Hand-edited Caddy v6 file warns

- **GIVEN** `infra/caddy/compose.yml` has a managed header for `caddy` version 6
- **WHEN** the user runs `holo docker config infra` or `holo docker up infra`
- **THEN** holo logs a warning naming Caddy version 7 and `holo update --force`

## MODIFIED Requirements

### Requirement: Docker network

For stack `<stack>`, holo SHALL look for `<docker_network>_<stack>` by exact name in `docker network ls --format {{.Name}}`, never by pattern or ID prefix. When missing, holo SHALL create it with `docker network create --label holo.managed=true --label holo.stack=<stack> <docker_network>_<stack>`. When `docker network ls` fails, holo SHALL fail without creating a network.

#### Scenario: First deploy of stack apps

- **GIVEN** `holo_apps` does not exist and `docker_network` is `holo`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network with `docker network create --label holo.managed=true --label holo.stack=apps holo_apps`

#### Scenario: Similar network name

- **GIVEN** a network `axb_apps` exists and `docker_network` is `a.b`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network `a.b_apps`

### Requirement: Tunnel network

When `.compose.auto.ingress.yml` for `<stack>` declares `<tunnel_network>_<stack>` for this stack's services, `up` SHALL check that exact name in its `docker network ls` output and create it when missing with `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=<stack> <tunnel_network>_<stack>`. `up` SHALL NOT create another stack's discovered network. `down` SHALL keep it.

#### Scenario: First routed deploy

- **GIVEN** `holo_apps` exists, `holo_tunnel_apps` does not, and one service in `apps` gets a public route
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=apps holo_tunnel_apps`

#### Scenario: Stack without routes

- **GIVEN** no service in `apps` joins the tunnel network
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network create` for `holo_tunnel_apps`

### Requirement: Direct network

When `.compose.auto.ingress.yml` for `<stack>` declares `<direct_network>_<stack>` for this stack's services, `up` SHALL check that exact name in its `docker network ls` output and create it when missing with `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=<stack> <direct_network>_<stack>`, after any tunnel network. `up` SHALL NOT create another stack's discovered network. `down` SHALL keep it.

#### Scenario: First direct deploy

- **GIVEN** `holo_media` exists, `holo_direct_media` does not, and one service in `media` gets a direct route
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=media holo_direct_media`, before `docker compose pull`

#### Scenario: Shared name

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo fails before creating any network because `tunnel_network` and `direct_network` must be distinct

#### Scenario: Stack without direct routes

- **GIVEN** no service in `media` joins the direct network
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs no `docker network create` for `holo_direct_media`

### Requirement: Validate with config

`holo docker config` SHALL generate files, run `docker compose … config --quiet`, read the resolved config, validate `holo.networks` and network collisions, plan `.compose.auto.networks.yml` and `.compose.auto.ingress.yml`, and re-validate any written override before logging `configuration is valid`. Unreadable config or invalid `holo.networks` SHALL fail and clear stale overrides. Failed controller discovery SHALL warn on `config` and fail on `up`.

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
- **THEN** holo fails without recreating `dockflare-cloudflared`

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that service names must be unique across registered stacks. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** the stack `home` has `web` and the registered stack `media` has `web`
- **WHEN** the user runs `holo docker up home`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys `home`

### Requirement: Generated files after a refused project

When the project folder check of `up` or `down` refuses the stack, the stack's generated files under the hidden (`.compose.auto.yml`, `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, `.compose.auto.ingress.yml`), staged, and former names SHALL be as they were before the command. holo SHALL put back each file it changed or removed and remove each file it created. When holo can't put a file back, it SHALL warn and still fail with the refusal.

#### Scenario: A refusal leaves the generated files

- **GIVEN** the stack folder holds `.compose.auto.yml`, `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, and `.compose.auto.ingress.yml`, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and all four files hold the same bytes as before

#### Scenario: A refusal leaves no new generated file

- **GIVEN** the stack folder holds no generated file, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the stack folder still holds no generated file

#### Scenario: A refusal restores files removed during migration

- **GIVEN** the stack holds regular files under the former generated names, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, restores the three former files with their original bytes, and removes any hidden generated files it created
