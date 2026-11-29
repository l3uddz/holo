## MODIFIED Requirements

### Requirement: Template content

The template that `--image` uses SHALL define one service of that name, with every value quoted. The service SHALL use the given image, the service name as `container_name`, `<name>.internal` as `hostname`, and `restart: unless-stopped`. It SHALL run as `${HOLO_UID}:${HOLO_GID}`, set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback, and bind-mount `${HOLO_DATA_DIR}/<name>` to `/config` in the long volume syntax.

#### Scenario: Data path with a colon

- **GIVEN** `data_dir` is `/srv/a:b`
- **WHEN** Compose reads the new service
- **THEN** the bind source stays `/srv/a:b/<name>`, because the long volume syntax has no `:` separator

#### Scenario: Internal hostname

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` sets `hostname: "whoami.internal"`
- **AND** another stack's container on the same network reaches it as `whoami.internal`

## ADDED Requirements

### Requirement: Template option

`holo docker new <core|app> <name> --template <template>` SHALL create `<group>/<name>/compose.yml` from that built-in template, with the same name checks as `--image`. `dockflare` is the only template. holo SHALL need exactly one of `--image` and `--template`. holo SHALL refuse `--template` together with `--image`, `--public`, `--private`, or `--port`, and SHALL refuse an unknown template with an error that lists the known ones. Each refusal SHALL exit with a non-zero code and create nothing.

#### Scenario: New service from a built-in template

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** holo creates `core/dockflare/compose.yml` from the Dockflare template
- **AND** `holo docker ls` shows `enabled   core/dockflare`

#### Scenario: Neither image nor template

- **WHEN** the user runs `holo docker new app web`
- **THEN** holo fails with a usage error that names `--image` and `--template` as the missing arguments, and creates nothing

#### Scenario: Template with an image

- **WHEN** the user runs `holo docker new core dockflare --template dockflare --image nginx:1.27`
- **THEN** holo fails with a usage error that names `--template` and `--image`, exits with code 2, and creates nothing

#### Scenario: Template with an ingress option

- **WHEN** the user runs `holo docker new core dockflare --template dockflare` with one of `--public`, `--private`, or `--port 5000`
- **THEN** holo fails with a usage error that names `--template` and that option, exits with code 2, and creates nothing

#### Scenario: Unknown template

- **WHEN** the user runs `holo docker new core proxy --template caddy`
- **THEN** holo fails with an error that names `dockflare` as the possible value, and creates nothing

### Requirement: Dockflare template services

The Dockflare template for the name `<name>` SHALL define four services: `<name>` (Dockflare), `<name>-redis`, `<name>-socket-proxy`, and `<name>-cloudflared`. Each SHALL use its service name as `container_name`, `restart: unless-stopped`, and an image pinned to a version tag, never `latest` or `stable`. Every value SHALL be quoted. The template SHALL define no named volumes.

#### Scenario: Services of a new Dockflare stack

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** `core/dockflare/compose.yml` defines the services `dockflare`, `dockflare-redis`, `dockflare-socket-proxy`, and `dockflare-cloudflared`
- **AND** no image in it ends in `:latest` or `:stable`
- **AND** it has no top-level `volumes` section

#### Scenario: Other name

- **WHEN** the user runs `holo docker new core tunnel --template dockflare`
- **THEN** `core/tunnel/compose.yml` defines the services `tunnel`, `tunnel-redis`, `tunnel-socket-proxy`, and `tunnel-cloudflared`

### Requirement: Dockflare service

The `<name>` service SHALL run Dockflare in external mode (`USE_EXTERNAL_CLOUDFLARED=true`), as `${HOLO_UID}:${HOLO_GID}`, with `hostname` `<name>.internal`, and SHALL set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback. It SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/app/data` in the long volume syntax, and SHALL reach Redis and the Docker API through the template's `<name>-redis` and `<name>-socket-proxy` services.

#### Scenario: Data path

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `core/dockflare`
- **THEN** holo creates `/srv/data/dockflare` if it is missing, and Dockflare keeps its encrypted configuration and its key there

#### Scenario: Backends

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** the `dockflare` service sets `REDIS_URL` to `redis://dockflare-redis:6379/0` and `DOCKER_HOST` to `tcp://dockflare-socket-proxy:2375`

### Requirement: Dockflare web UI

The `<name>` service SHALL publish container port 5000 on host port 5000 at `127.0.0.1` only, in the long port syntax, whatever `lan_ip` is. The template SHALL add no `holo.ingress` label, so the UI gets no tunnel route unless the user adds one. Its comments SHALL say how to reach the UI through an SSH tunnel, and that a wider binding belongs in `compose.local.yml` after the setup wizard is done.

#### Scenario: Host with a LAN address

- **GIVEN** `lan_ip` is `192.0.2.10`
- **WHEN** the Dockflare stack is up
- **THEN** the setup wizard is reachable at `http://127.0.0.1:5000` on the host, and not at `http://192.0.2.10:5000`

#### Scenario: Setup from another machine

- **GIVEN** the Dockflare stack is up on the host `server`
- **WHEN** the user runs `ssh -L 5000:127.0.0.1:5000 server` on their own machine
- **THEN** the wizard is reachable at `http://127.0.0.1:5000` on that machine

### Requirement: Dockflare template networks

The template SHALL declare two networks: `<name>_internal` with `internal: true`, and `<name>_egress`. `<name>-redis` and `<name>-socket-proxy` SHALL join only `<name>_internal`. `<name>` SHALL join both, so it reaches the Cloudflare API, and SHALL NOT join the `default` network, so other services on `docker_network` cannot reach it. `<name>-cloudflared` SHALL join only the `default` network in the template.

#### Scenario: Backends without internet access

- **WHEN** Compose resolves a stack with `core/dockflare`
- **THEN** `dockflare-redis` and `dockflare-socket-proxy` are only on the network `dockflare_internal`, which has no route outside the host
- **AND** `dockflare` is on `dockflare_internal` and `dockflare_egress`, and not on `docker_network`

#### Scenario: Peer on the stack's network

- **GIVEN** the Dockflare stack is up, and another container is on `docker_network`
- **WHEN** that container connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

### Requirement: Socket proxy allow-list

`<name>-socket-proxy` SHALL mount `/var/run/docker.sock` read-only, accept connections only from `<name>`, and refuse every request that its allow-list does not name. The allow-list SHALL hold only `GET` and `HEAD` for ping, version, events, the container list, and one container's inspect data. Every other method and path SHALL be refused, including container logs, archives, exports, and every `POST`.

#### Scenario: Write request

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` sends a request to create a container through the proxy
- **THEN** the proxy refuses it

#### Scenario: Read outside the allow-list

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` asks the proxy for another container's logs or for a file archive from it
- **THEN** the proxy refuses it

#### Scenario: Calls Dockflare needs

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` lists containers, inspects one, and watches events through the proxy
- **THEN** the proxy allows each request

### Requirement: Cloudflared in external mode

`<name>-cloudflared` SHALL run `tunnel --no-autoupdate run` and read the tunnel token from its `TUNNEL_TOKEN` environment variable, never from its command line. It SHALL carry the label `holo.ingress.controller: "tunnel"`.

#### Scenario: Token outside the command line

- **WHEN** the Dockflare stack is up
- **THEN** `docker ps --no-trunc` shows no tunnel token in the command of `dockflare-cloudflared`

#### Scenario: Controller label

- **WHEN** the Dockflare stack is up
- **THEN** `docker ps --filter label=holo.ingress.controller=tunnel` lists `dockflare-cloudflared`

### Requirement: Required tunnel variables

The template SHALL take the tunnel token from the variable `TUNNEL_TOKEN` and the tunnel ID from `TUNNEL_ID`, and SHALL stop Compose with the hint `run holo env set TUNNEL_TOKEN` or `run holo env set TUNNEL_ID` while one is unset or empty. Every command that loads the stack's Compose project, including `holo docker down`, SHALL fail with that hint until both are set.

#### Scenario: Variables not stored yet

- **GIVEN** `core/dockflare` was created from the template and neither variable is stored
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo env set TUNNEL_TOKEN` or `run holo env set TUNNEL_ID`

#### Scenario: Variables stored

- **GIVEN** the user ran `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`
- **WHEN** the user runs `holo docker config`
- **THEN** the configuration is valid, and holo prints neither value

#### Scenario: Teardown after a variable was removed

- **GIVEN** the Dockflare stack is up, and the user ran `holo env unset TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker down`
- **THEN** Compose fails with the hint `run holo env set TUNNEL_TOKEN` and stops nothing
- **AND** after the user stores any value with `holo env set TUNNEL_TOKEN`, `holo docker down` stops the stack

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel in the Cloudflare dashboard, store its token with `holo env set TUNNEL_TOKEN` and its ID with `holo env set TUNNEL_ID`, set `public_domain`, make `${HOLO_DATA_DIR}/<name>` writable by `uid`, run `holo docker up`, and open the setup wizard at `127.0.0.1:5000`, for example through an SSH tunnel. The lines SHALL name no value.

#### Scenario: Created from the template

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo config set public_domain`, and `holo docker up`
