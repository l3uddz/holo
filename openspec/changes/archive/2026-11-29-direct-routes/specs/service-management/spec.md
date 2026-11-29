## ADDED Requirements

### Requirement: Caddy template services

The Caddy template for the name `<name>` SHALL define two services: `<name>` (caddy-docker-proxy) and `<name>-socket-proxy`. Each SHALL use its service name as `container_name`, `restart: unless-stopped`, and an image pinned to a version tag. Every value SHALL be quoted. The template SHALL define no named volumes, and one network, `<name>_internal`, with `internal: true`.

#### Scenario: Services of a new Caddy service

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** `core/caddy/compose.yml` defines the services `caddy` and `caddy-socket-proxy`, the network `caddy_internal` with `internal: true`, and no top-level `volumes` section
- **AND** no image in it ends in `:latest` or `:stable`

### Requirement: Caddy service

The `<name>` service SHALL run as `${HOLO_UID}:${HOLO_GID}` with a read-only root filesystem, no capabilities, `no-new-privileges`, and the sysctl `net.ipv4.ip_unprivileged_port_start` set to `0`. It SHALL publish `80/tcp`, `443/tcp`, and `443/udp`, and SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/data`, with `XDG_CONFIG_HOME` set to `/data/config`, so that Caddy keeps all its state in that one folder.

#### Scenario: Data paths

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `core/caddy`
- **THEN** holo creates `/srv/data/caddy` if it is missing, and Caddy keeps its certificates under `/srv/data/caddy/caddy` and its saved configuration under `/srv/data/caddy/config`

### Requirement: Caddy service wiring

The `<name>` service SHALL set `CADDY_DOCKER_LABEL_PREFIX` to `holo.caddy`, `CADDY_INGRESS_NETWORKS` to `${HOLO_DIRECT_NETWORK}`, and `DOCKER_HOST` to `tcp://<name>-socket-proxy:2375`, carry the label `holo.ingress.controller: "direct"`, and declare only the network `<name>_internal`.

#### Scenario: Networks after holo wires it

- **GIVEN** `core/caddy` was created from the template, with the defaults for `docker_network` and `direct_network`
- **WHEN** the user runs `holo docker config`
- **THEN** the resolved `caddy` service is on `caddy_internal` and `holo_direct`, and not on `holo`

#### Scenario: Labels for another Caddy

- **GIVEN** the Caddy service is up, and another container has the labels `caddy: other.example.org` and `caddy.reverse_proxy: 192.0.2.20:80`
- **WHEN** Caddy reads the containers' labels
- **THEN** it serves no site for `other.example.org`

### Requirement: Caddy admin API and secrets

The `<name>` service SHALL set `CADDY_ADMIN` to `off`, so that Caddy's admin API is off unless a `holo.caddy` label sets Caddy's `admin` option. Its environment SHALL hold no secret, because labels from any container or image on the host can read it through Caddy's templates.

#### Scenario: Admin API off

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** the `caddy` service in `core/caddy/compose.yml` sets `CADDY_ADMIN: "off"` and no token, password, or key

### Requirement: Caddy socket proxy

`<name>-socket-proxy` SHALL run as `65534:${HOLO_DOCKER_GID}` without root, mount `/var/run/docker.sock` read-only, listen on all addresses of `<name>_internal` and publish no port, accept connections only from `<name>`, and be only on that network. Its allow-list SHALL hold only `GET` for ping, info, events, the container list, and the network list, and `HEAD` for ping. Every other method and path SHALL be refused, including container and network inspect, logs, archives, and every `POST`.

#### Scenario: Calls Caddy needs

- **GIVEN** the Caddy service is up
- **WHEN** `caddy` pings Docker, reads its info, lists containers and networks, and watches events through the proxy
- **THEN** the proxy allows each request

#### Scenario: Write request

- **GIVEN** the Caddy service is up
- **WHEN** `caddy` sends a request to create a container through the proxy
- **THEN** the proxy refuses it

### Requirement: Caddy socket proxy hardening

`<name>-socket-proxy` SHALL have a read-only root filesystem, drop every capability, and set `no-new-privileges`.

#### Scenario: Hardened proxy

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** `caddy-socket-proxy` in `core/caddy/compose.yml` has `read_only: true`, `cap_drop: ["ALL"]`, and `security_opt: ["no-new-privileges:true"]`

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80, TCP 443, and UDP 443 to this host, create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, create a DNS-only record for each direct hostname that points at this host's public address, run `holo docker up`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `install -d -o`, a DNS-only record, `holo docker up`, and `holo.ingress: direct`

## MODIFIED Requirements

### Requirement: Template option

`holo docker new <core|app> <name> --template <template>` SHALL create `<group>/<name>/compose.yml` from that built-in template, with the same name checks as `--image`. The templates are `dockflare` and `caddy`. holo SHALL need exactly one of `--image` and `--template`. holo SHALL refuse `--template` together with `--image`, `--port`, or an ingress option, and an unknown template with an error that lists the known ones. Each refusal SHALL exit with a non-zero code and create nothing.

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

- **WHEN** the user runs `holo docker new core dockflare --template dockflare` with one of `--public`, `--private`, `--direct`, or `--port 5000`
- **THEN** holo fails with a usage error that names `--template` and that option, exits with code 2, and creates nothing

#### Scenario: Unknown template

- **WHEN** the user runs `holo docker new core proxy --template traefik`
- **THEN** holo fails with an error that names `dockflare` and `caddy` as the possible values, and creates nothing

### Requirement: Ingress options for new services

`holo docker new` SHALL accept one of `--public`, `--private`, and `--direct`, each together with `--port <port>`, where the port is a number from 1 to 65535. With them, the template SHALL also hold the labels `holo.ingress` and `holo.port`, quoted, and a comment that points to the README and to `compose.local.yml`. holo SHALL refuse two of these options together, any of them without `--port`, and `--port` alone. Without these options the template SHALL stay as it is.

#### Scenario: New public service

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10 --public --port 80`
- **THEN** `app/whoami/compose.yml` holds `holo.ingress: "public"` and `holo.port: "80"` under the service's `labels`

#### Scenario: New direct service

- **WHEN** the user runs `holo docker new app media --image plexinc/pms-docker:1.41.0 --direct --port 32400`
- **THEN** `app/media/compose.yml` holds `holo.ingress: "direct"` and `holo.port: "32400"` under the service's `labels`

#### Scenario: Missing port

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10 --private`
- **THEN** holo fails with an error that `--private` needs `--port`, and creates nothing

#### Scenario: No ingress options

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** the template has no `labels` section
