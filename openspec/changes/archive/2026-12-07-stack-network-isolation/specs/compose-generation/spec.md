## ADDED Requirements

### Requirement: Link networks file

When at least one resolved service has a valid `holo.networks` label (not empty or `none`) and no `network_mode`, holo SHALL write `.compose.auto.networks.yml` after the header. For each unique link name `<name>` in sorted order, holo SHALL declare external `<docker_network>_link_<name>` under key `holo_link_<name>`, attach matching services, and keep `default: {}` only when the service already uses `default`. Values SHALL be quoted with `$` escaped as `$$`.

#### Scenario: Two services linked across stacks

- **GIVEN** the default `docker_network`, and the service `postgres` in stack `apps` on the default network with `holo.networks: "postgres"`
- **WHEN** holo writes `.compose.auto.networks.yml` for `apps`
- **THEN** the file holds, after the header:

  ```yaml
  networks:
    holo_link_postgres:
      name: "holo_link_postgres"
      external: true
  services:
    "postgres":
      networks:
        default: {}
        holo_link_postgres: {}
  ```

#### Scenario: Multiple link names and deduplication

- **GIVEN** the service `analytics` on the default network with `holo.networks: "redis, postgres, redis"`
- **WHEN** holo writes `.compose.auto.networks.yml`
- **THEN** it declares `holo_link_postgres` before `holo_link_redis` and attaches `analytics` to `default`, `holo_link_postgres`, and `holo_link_redis`

#### Scenario: Service with its own networks only

- **GIVEN** the service `db` declares only `networks: { db_internal: {} }` and sets `holo.networks: "postgres"`
- **WHEN** holo writes `.compose.auto.networks.yml`
- **THEN** `db` gets only `holo_link_postgres: {}` under `networks`, without adding `default: {}`

### Requirement: Link networks label validation

`holo.networks` SHALL accept `""`, `none`, or a comma-separated list of link names (trimmed), each 1 to 63 lowercase ASCII letters, digits, `_`, and `-` starting with a letter or digit. An invalid entry SHALL fail `holo docker config` and `holo docker up` with an error naming the service and allowed characters, never echoing the value. A service with `network_mode` and a valid `holo.networks` label SHALL warn, naming the service, and get no link network.

#### Scenario: Link turned off in local override

- **GIVEN** `web/compose.yml` sets `holo.networks: "postgres"` and `web/compose.local.yml` sets `holo.networks: "none"`
- **WHEN** holo plans link networks
- **THEN** holo writes no `.compose.auto.networks.yml` and logs no warning

#### Scenario: Invalid link name fails without echoing the value

- **GIVEN** the service `web` sets `holo.networks: "bad name"`
- **WHEN** the user runs `holo docker config` or `holo docker up`
- **THEN** holo fails with an error naming `web` and the allowed characters, without repeating `bad name`

#### Scenario: Host-mode service with holo.networks warns

- **GIVEN** the service `media` has `network_mode: host` and `holo.networks: "postgres"`
- **WHEN** holo plans link networks
- **THEN** holo warns that it cannot attach link networks to `media` with `network_mode`, and writes no entry for `media`

### Requirement: Fresh link networks on every run

holo SHALL keep any existing `.compose.auto.networks.yml` while resolving the configuration and omit it from that resolution. It SHALL replace it atomically after planning when at least one service uses a link network, or remove it after an empty plan or failed resolution. `holo docker down` SHALL omit `.compose.auto.networks.yml` throughout and remove it after Compose returns.

#### Scenario: Last link removed

- **GIVEN** an earlier run wrote `.compose.auto.networks.yml` for `web`
- **WHEN** `web` changes to `holo.networks: none` and the user runs `holo docker config`
- **THEN** holo removes `.compose.auto.networks.yml` and logs `· removed .compose.auto.networks.yml: no service uses link networks` once
- **AND** a later `holo docker config` logs nothing about the file

#### Scenario: Down with an old link networks file

- **GIVEN** a previous run wrote `.compose.auto.networks.yml`
- **WHEN** holo runs `docker compose down`
- **THEN** the command omits `.compose.auto.networks.yml` and holo removes it after the command returns

## MODIFIED Requirements

### Requirement: Generated Compose file

Before `up`, `down`, and `config`, holo SHALL write `.compose.auto.yml` in the stack root, starting with a header comment that says holo generated it. The file SHALL make the stack's default network the external network named `<docker_network>_<stack>`, where `<stack>` is the stack's registered name, with the name quoted. It SHALL include each enabled service as `./<name>/compose.yml`, sorted by the byte order of that path. A local override SHALL keep the entry's position.

#### Scenario: Two core services

- **GIVEN** the registered stack `infra` with the enabled services `redis` and `proxy`, and the default `docker_network`
- **WHEN** the user runs `holo docker config`
- **THEN** `.compose.auto.yml` holds, after the header:

  ```yaml
  networks:
    default:
      name: "holo_infra"
      external: true
  include:
    - ./proxy/compose.yml
    - ./redis/compose.yml
  ```

#### Scenario: No enabled service

- **GIVEN** every service in stack `apps` is disabled
- **WHEN** holo generates the file
- **THEN** `.compose.auto.yml` holds only the header and the `holo_apps` network

#### Scenario: Configured network

- **GIVEN** `holo config set docker_network edge` and the registered stack `apps`
- **WHEN** holo generates the file
- **THEN** the default network is `name: "edge_apps"`

### Requirement: Compose invocation

holo SHALL run Compose from the stack root. After generation it SHALL use `docker compose [-f compose.yml] -f .compose.auto.yml [-f .compose.auto.labels.yml] [-f .compose.auto.networks.yml] [-f .compose.auto.ingress.yml] <args>`. It SHALL pass the base file and labels file when present. It SHALL pass `.compose.auto.networks.yml` and `.compose.auto.ingress.yml` only after writing them for the current run.

#### Scenario: Stack with a base file

- **GIVEN** the stack root has a `compose.yml`
- **WHEN** holo runs a Compose command after generation
- **THEN** the command starts with `docker compose -f compose.yml -f .compose.auto.yml`

#### Scenario: Stack with tunnel routes

- **GIVEN** holo wrote `.compose.auto.labels.yml` and `.compose.auto.ingress.yml`
- **WHEN** holo runs `docker compose pull`
- **THEN** the command is `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull`

#### Scenario: Stack with link networks and tunnel routes

- **GIVEN** holo wrote `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, and `.compose.auto.ingress.yml`
- **WHEN** holo runs `docker compose pull`
- **THEN** the command is `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.networks.yml -f .compose.auto.ingress.yml pull`
