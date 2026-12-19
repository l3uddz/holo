# Spec Delta

## MODIFIED Requirements

### Requirement: Link networks file

When any resolved service has a valid `holo.networks` label (not empty or `none`) and no `network_mode`, holo SHALL write `.compose.auto.networks.yml` after the header. For each unique link `<name>` (sorted), holo SHALL declare external `<docker_network>_link_<name>` under `holo_link_<name>` (refusing if the stack already declares that key, including in inactive profiles), attach matching services, and keep `default: {}` only when used. Values SHALL be quoted with `$` as `$$`.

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

#### Scenario: Link key collides with an inactive profile's network

- **GIVEN** an active service sets `holo.networks: "postgres"` and an inactive-profile service declares top-level network key `holo_link_postgres`
- **WHEN** the user runs `holo docker config` or `holo docker up`
- **THEN** holo refuses the collision before publishing `.compose.auto.networks.yml`
