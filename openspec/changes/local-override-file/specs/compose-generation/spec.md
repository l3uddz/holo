# Spec Delta

## MODIFIED Requirements

### Requirement: Generated Compose file

Before `up`, `down`, and `config`, holo SHALL write `compose.auto.yml` in the stack root, starting with a header comment that says holo generated it. The file SHALL make the stack's default network the external network named by `docker_network`, with the name quoted. It SHALL include each enabled service as `./<group>/<name>/compose.yml`, `core` first, then `app`, each sorted by the byte order of that path. A local override SHALL keep the entry's position.

#### Scenario: Two core services

- **GIVEN** the enabled services `core/redis` and `core/proxy`, and the default `docker_network`
- **WHEN** the user runs `holo docker config`
- **THEN** `compose.auto.yml` holds, after the header:

  ```yaml
  networks:
    default:
      name: "holo"
      external: true
  include:
    - ./core/proxy/compose.yml
    - ./core/redis/compose.yml
  ```

#### Scenario: No enabled service

- **GIVEN** every service is disabled
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` holds only the header and the network

#### Scenario: Configured network

- **GIVEN** `holo config set docker_network edge`
- **WHEN** holo generates the file
- **THEN** the default network is `name: "edge"`

## ADDED Requirements

### Requirement: Local override file

When an enabled service's directory holds a regular file named `compose.local.yml`, holo SHALL include it after the service's `compose.yml`, as one include entry with a `path` list of both files. Compose then merges the override into the service with its normal rules. A `compose.local.yml` that is a directory or another non-regular entry SHALL NOT be included. holo SHALL never write or change `compose.local.yml`.

#### Scenario: Service with a local override

- **GIVEN** the enabled services `core/redis` and `app/web`, where `app/web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo docker config`
- **THEN** the include section of `compose.auto.yml` is:

  ```yaml
  include:
    - ./core/redis/compose.yml
    - path:
        - ./app/web/compose.yml
        - ./app/web/compose.local.yml
  ```

#### Scenario: Override changes the service

- **GIVEN** `app/web/compose.yml` sets the label `tier: shared`, and `app/web/compose.local.yml` sets `labels: !reset {}`
- **WHEN** Compose reads the generated files
- **THEN** the `web` service has none of the labels from `compose.yml`, while holo's own labels from `compose.auto.labels.yml` still apply

#### Scenario: Relative paths in the override

- **GIVEN** `app/web/compose.local.yml` bind-mounts `./site`
- **WHEN** Compose reads the generated files
- **THEN** the bind source is `app/web/site` in the stack, the same directory that relative paths in `app/web/compose.yml` use

#### Scenario: Disabled service with a local override

- **GIVEN** `app/web` holds `compose.local.yml` and a `.disabled` file
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes neither of its files

#### Scenario: Override that is a directory

- **GIVEN** `app/web/compose.local.yml` is a directory
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes `app/web` as `- ./app/web/compose.yml`

#### Scenario: Override in the debug log

- **GIVEN** `app/web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo -v docker config`
- **THEN** the debug line that lists the include for `app/web` also names `compose.local.yml`
