## MODIFIED Requirements

### Requirement: Generated Compose file

Before `up`, `down`, and `config`, holo SHALL write `compose.auto.yml` in the stack root, starting with a header comment that says holo generated it. The file SHALL make the stack's default network the external network named by `docker_network`, with the name quoted. It SHALL include each enabled service as `./<name>/compose.yml`, sorted by the byte order of that path. A local override SHALL keep the entry's position.

#### Scenario: Two core services

- **GIVEN** the stack `infra` with the enabled core services `redis` and `proxy`, and the default `docker_network`
- **WHEN** the user runs `holo docker config`
- **THEN** `compose.auto.yml` holds, after the header:

  ```yaml
  networks:
    default:
      name: "holo"
      external: true
  include:
    - ./proxy/compose.yml
    - ./redis/compose.yml
  ```

#### Scenario: No enabled service

- **GIVEN** every service is disabled
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` holds only the header and the network

#### Scenario: Configured network

- **GIVEN** `holo config set docker_network edge`
- **WHEN** holo generates the file
- **THEN** the default network is `name: "edge"`

### Requirement: Disabled services

A service SHALL be disabled when its directory holds a regular file named `.disabled`. holo SHALL leave a disabled service out of `compose.auto.yml`. A `.disabled` directory or other non-regular entry SHALL NOT disable the service.

#### Scenario: Disabled service

- **GIVEN** `plex/.disabled` is a regular file
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` has no include for `plex`

### Requirement: Local override file

When an enabled service's directory holds a regular file named `compose.local.yml`, holo SHALL include it after the service's `compose.yml`, as one include entry with a `path` list of both files. Compose then merges the override into the service with its normal rules. A symbolic link to a regular file SHALL count as that file. A `compose.local.yml` that is a directory, a dangling link, or another non-regular entry SHALL NOT be included.

#### Scenario: Service with a local override

- **GIVEN** the enabled services `redis` and `web`, where `web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo docker config`
- **THEN** the include section of `compose.auto.yml` is:

  ```yaml
  include:
    - ./redis/compose.yml
    - path:
        - "./web/compose.yml"
        - "./web/compose.local.yml"
  ```

#### Scenario: Paths with special characters

- **GIVEN** an enabled service directory `web #2` with a `compose.local.yml`
- **WHEN** Compose reads the generated files
- **THEN** both paths in its `path` list are quoted, with `$` written as `$$`, so Compose reads the directory name unchanged

#### Scenario: Override changes the service

- **GIVEN** `web/compose.yml` sets the label `tier: shared`, and `web/compose.local.yml` sets `labels: !reset {}`
- **WHEN** Compose reads the generated files
- **THEN** the `web` service has none of the labels from `compose.yml`, while holo's own labels from `compose.auto.labels.yml` still apply

#### Scenario: Relative paths in the override

- **GIVEN** `web/compose.local.yml` bind-mounts `./site`
- **WHEN** Compose reads the generated files
- **THEN** the bind source is `web/site` in the stack, the same directory that relative paths in `web/compose.yml` use

#### Scenario: Disabled service with a local override

- **GIVEN** `web` holds `compose.local.yml` and a `.disabled` file
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes neither of its files

#### Scenario: Symlinked override

- **GIVEN** `web/compose.local.yml` is a symbolic link to a regular file elsewhere in the stack
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes the link after `web/compose.yml`

#### Scenario: Override that is a directory

- **GIVEN** `web/compose.local.yml` is a directory
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes `web` as `- ./web/compose.yml`

#### Scenario: Override in the debug log

- **GIVEN** `web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo -v docker config`
- **THEN** the debug line that lists the include for `web` also names `compose.local.yml`

### Requirement: Labels

Each time it generates `compose.auto.yml`, holo SHALL also write `compose.auto.labels.yml`. That file SHALL give every service that Compose lists the labels `holo.managed: "true"` and `holo.stack: <stack directory name>`, merged with the service's own labels. holo SHALL quote service names and the stack name, and write `$` as `$$`, so Compose never substitutes a variable in them.

#### Scenario: Labels on every service

- **GIVEN** a stack directory named `media` with the service `plex`, whose Compose name is `plex`
- **WHEN** holo generates the files
- **THEN** `compose.auto.labels.yml` gives `plex` the labels `holo.managed: "true"` and `holo.stack: "media"`
- **AND** `docker ps --filter label=holo.stack=media` finds its container after `up`

#### Scenario: Variable syntax in the stack name

- **GIVEN** a stack directory named `stack${SECRET}`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` holds the directory name exactly, and Compose substitutes nothing

### Requirement: Writers of the local override

Generating the Compose files, `up`, `down`, and `config` SHALL never write or change `compose.local.yml`. Only `holo docker override` SHALL write it, when the user runs that command.

#### Scenario: Deploy leaves the override alone

- **GIVEN** `web/compose.local.yml` exists
- **WHEN** the user runs `holo docker up`
- **THEN** the file holds the same bytes, owner, and mode as before

### Requirement: Autoheal label

While `autoheal_label` is set, `compose.auto.labels.yml` SHALL also give each service the label `<autoheal_label>: "true"`, unless the service sets that label itself in any file Compose merges for it. To read the services' own labels, holo SHALL list them with `config --format json` instead of `config --services`, with the same profile and fallback rules, and SHALL never show that output. While `autoheal_label` is unset, holo SHALL write and run the same as before.

#### Scenario: Label on every service

- **GIVEN** `autoheal_label` is `autoheal`, and the services `redis` and `web` set no `autoheal` label
- **WHEN** holo generates the files
- **THEN** `compose.auto.labels.yml` gives both `autoheal: "true"` besides `holo.managed` and `holo.stack`

#### Scenario: A service opts out

- **GIVEN** `autoheal_label` is `autoheal`, and `web/compose.local.yml` sets `autoheal: "false"` on `web`
- **WHEN** holo generates the files
- **THEN** `compose.auto.labels.yml` gives `web` no `autoheal` label, so `web` keeps `autoheal: "false"`

#### Scenario: Autoheal off

- **GIVEN** `autoheal_label` is unset
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the services with `config --services`, and `compose.auto.labels.yml` holds only `holo.managed` and `holo.stack`
