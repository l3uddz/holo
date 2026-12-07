## MODIFIED Requirements

### Requirement: Template content

The template that `--image` uses SHALL define one service of that name, with every value quoted. The service SHALL use the given image, the service name as `container_name`, `<name>.internal` as `hostname`, and `restart: unless-stopped`. It SHALL run as `${HOLO_UID}:${HOLO_GID}`, set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback, and bind-mount `${HOLO_DATA_DIR}/<name>` to `/config` in the long volume syntax.

#### Scenario: Data path with a colon

- **GIVEN** `data_dir` is `/srv/a:b`
- **WHEN** Compose reads the new service
- **THEN** the bind source stays `/srv/a:b/<name>`, because the long volume syntax has no `:` separator

#### Scenario: Internal hostname

- **GIVEN** one stack `apps` is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `whoami/compose.yml` sets `hostname: "whoami.internal"`
- **AND** another container in the same stack (or linked with `holo.networks`) reaches it as `whoami.internal`

### Requirement: Dockflare template networks

The template SHALL declare two networks: `<name>_internal` with `internal: true`, and `<name>_egress`. `<name>-redis` and `<name>-socket-proxy` SHALL join only `<name>_internal`. `<name>` SHALL join both, so it reaches the Cloudflare API, and SHALL NOT join `default`, so services on stack or ingress networks cannot reach it. `<name>-cloudflared` SHALL join only `<name>_egress` in the template, so it reaches Cloudflare and `<name>:5000` without joining any stack's default network.

#### Scenario: Backends without internet access

- **WHEN** Compose resolves a stack with `dockflare`
- **THEN** `dockflare-redis` and `dockflare-socket-proxy` are only on `dockflare_internal`, which has no route outside the host
- **AND** `dockflare` is on `dockflare_internal` and `dockflare_egress`, and not on `holo_infra`

#### Scenario: Peer on the stack's network

- **GIVEN** the Dockflare stack is up, and another container is on a stack default network
- **WHEN** that container connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

#### Scenario: Cloudflared reaches the UI

- **GIVEN** `infra` has `dockflare`, and `apps` has an existing managed tunnel network `holo_tunnel_apps`
- **WHEN** Compose resolves `infra` for `holo docker config infra`
- **THEN** `dockflare-cloudflared` is on `dockflare_egress` and `holo_tunnel_apps`, and not on `holo_infra`

#### Scenario: Peer on the tunnel network

- **GIVEN** the Dockflare stack is up, and a routed service in `apps`, not in host network mode, is on `holo_tunnel_apps`
- **WHEN** that service connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

### Requirement: Caddy template services

The Caddy template for `<name>` SHALL define `<name>` (caddy-docker-proxy) and `<name>-socket-proxy`, each with its service name as `container_name`, `restart: unless-stopped`, and a version-pinned image, with every value quoted and no named volumes. It SHALL define two networks: `<name>_internal` (`internal: true`) and `<name>_egress` (normal bridge for outbound Let's Encrypt traffic).

#### Scenario: Services of a new Caddy service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `caddy/compose.yml` defines `caddy` and `caddy-socket-proxy`, the networks `caddy_internal` (`internal: true`) and `caddy_egress`, and no top-level `volumes` section
- **AND** no image in it ends in `:latest` or `:stable`

### Requirement: Caddy service wiring

The `<name>` service SHALL set `CADDY_DOCKER_LABEL_PREFIX` to `holo.caddy`, `CADDY_INGRESS_NETWORKS` to `${HOLO_DIRECT_NETWORK}`, and `DOCKER_HOST` to `tcp://<name>-socket-proxy:2375`, carry the label `holo.ingress.controller: "direct"`, and declare the networks `<name>_internal` and `<name>_egress`.

#### Scenario: Networks after holo wires it

- **GIVEN** `caddy` was created from the template in `infra`, and registered stack `media` has the managed direct network `holo_direct_media`
- **WHEN** the user runs `holo docker config infra`
- **THEN** the resolved `caddy` service is on `caddy_internal`, `caddy_egress`, and `holo_direct_media`, and not on `holo_infra` or `holo_media`

#### Scenario: Labels for another Caddy

- **GIVEN** the Caddy service is up, and another container has the labels `caddy: other.example.org` and `caddy.reverse_proxy: 192.0.2.20:80`
- **WHEN** Caddy reads the containers' labels
- **THEN** it serves no site for `other.example.org`

### Requirement: Fixed names of template networks

Every network that a built-in template declares SHALL have the Docker name `holo_` followed by its key, such as `holo_dockflare_internal` for `dockflare_internal` and `holo_caddy_egress` for `caddy_egress`, whatever the stack's folder or Compose project is called. The keys SHALL stay `<name>_internal` and `<name>_egress`, so overrides keep working.

#### Scenario: Dockflare in the infra stack

- **GIVEN** the stack folder `infra` with `dockflare`, `caddy`, and `autoheal` from their templates
- **WHEN** the user runs `holo docker up infra`
- **THEN** Docker has `holo_dockflare_internal`, `holo_dockflare_egress`, `holo_caddy_internal`, `holo_caddy_egress`, and `holo_autoheal_internal`, and none named `infra_*`

#### Scenario: A service in another stack is routed

- **GIVEN** the infra stack runs Dockflare, and stack `media` has `plex` with a public route
- **WHEN** the user runs `holo docker up media`
- **THEN** `plex` joins `holo_media` and `holo_tunnel_media`, and no network of Dockflare's template

### Requirement: Create a service from an image

`holo docker new [<stack>/]<name> --image <image>` SHALL create `<name>/compose.yml` in that registered stack from holo's template, and log its path. Without `<stack>/`, holo SHALL use the only registered stack other than `infra`, and fail otherwise with the stacks to choose from. The name SHALL be a lowercase DNS label of 2 to 55 characters but not `core` or `app`. holo SHALL refuse a name that a directory of that stack, or a service of another stack, already has, and never overwrite a file.

#### Scenario: New app service

- **GIVEN** the only registered stack is `media`
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `whoami/compose.yml` in `media` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   whoami`

#### Scenario: Stack named in the address

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Several stacks and none named

- **GIVEN** the stacks `base`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo docker new <stack>/plex` and the stacks `base, media`, and creates nothing

#### Scenario: Infra left out

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Only infra registered

- **GIVEN** `infra` is the only registered stack
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo stack new <name>` and `holo docker new infra/plex`, and creates nothing

#### Scenario: App in infra by name

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/tool --image example/tool`
- **THEN** holo creates `tool/compose.yml` in `infra`

#### Scenario: Core service

- **WHEN** the user runs `holo docker new media/db --core --image postgres:17`
- **THEN** holo fails with a usage error that `--core` is not an option, and creates nothing

#### Scenario: Group in the address

- **WHEN** the user runs `holo docker new media/app/db --image postgres:17`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and creates nothing

#### Scenario: Name used in the same stack

- **GIVEN** the folder `web` exists in `media`, with or without its `compose.yml`
- **WHEN** the user runs `holo docker new media/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists, and creates nothing

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `web`
- **WHEN** the user runs `holo docker new base/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists in the stack `media` and that service names must be unique across registered stacks, and creates nothing

#### Scenario: Name that is not a hostname label

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

#### Scenario: Name of one character

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new x --image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, and creates nothing

#### Scenario: Name too long for its hostname

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new` with a name of 56 characters and `--image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, because Docker refuses the hostname `<name>.internal` over 64 bytes, and creates nothing

#### Scenario: Name of an old group folder

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new app --image nginx:1.27`, or uses the name `core`
- **THEN** holo fails with an error that the name is reserved because older holo versions used these folders, and creates nothing

#### Scenario: Name of a template's helper service

- **GIVEN** `infra` holds the service `autoheal` from the `autoheal` template, enabled or disabled
- **WHEN** the user runs `holo docker new infra/autoheal-socket-proxy --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service defines a Compose service of that name, and creates nothing

#### Scenario: Template whose helper name is in use

- **GIVEN** `infra` holds the service `caddy-socket-proxy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo fails with an error that the `caddy` template defines the Compose service `caddy-socket-proxy`, which the stack already uses, and creates nothing

#### Scenario: Renamed folder of a template service

- **GIVEN** `infra` holds the folder `watchdog`, whose `compose.yml` the `autoheal` template made for the service `watch`
- **WHEN** the user runs `holo docker new infra/watch-socket-proxy --image redis:7`, or `holo docker new infra/watch --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service `watchdog` defines a Compose service of that name, and creates nothing

#### Scenario: Empty mount point

- **GIVEN** the registered stack `media` is an empty folder, as an unmounted filesystem leaves it
- **WHEN** the user runs `holo docker new media/redis --image redis:7`
- **THEN** holo fails with an error that `media` is not a stack, which says to mount it or run `holo stack rm media`, and creates nothing
