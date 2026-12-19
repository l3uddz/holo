# compose-generation Specification

## Purpose

Define the Compose files that holo generates for a stack and how it calls `docker compose` with them, so that the same stack always gives the same Compose project, network, includes, and labels.

## Requirements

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

### Requirement: Quoting a single include path

For an include without a local override, holo SHALL leave the path unquoted if the service directory name contains only ASCII letters, digits, underscores, periods and hyphens. Otherwise, holo SHALL double-quote the path and write each `$` as `$$` so that Compose reads it literally.

#### Scenario: Service directory with a space and hash

- **GIVEN** the enabled service directory `web #2` without a `compose.local.yml`
- **WHEN** holo generates the file
- **THEN** the include entry is `- "./web #2/compose.yml"`

### Requirement: Disabled services

A service SHALL be disabled when its directory holds a regular file named `.disabled`. holo SHALL leave a disabled service out of `.compose.auto.yml`. A `.disabled` directory or other non-regular entry SHALL NOT disable the service.

#### Scenario: Disabled service

- **GIVEN** `plex/.disabled` is a regular file
- **WHEN** holo generates the file
- **THEN** `.compose.auto.yml` has no include for `plex`

### Requirement: Local override file

When an enabled service's directory holds a regular file named `compose.local.yml`, holo SHALL include it after the service's `compose.yml`, as one include entry with a `path` list of both files. Compose then merges the override into the service with its normal rules. A symbolic link to a regular file SHALL count as that file. A `compose.local.yml` that is a directory, a dangling link, or another non-regular entry SHALL NOT be included.

#### Scenario: Service with a local override

- **GIVEN** the enabled services `redis` and `web`, where `web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo docker config`
- **THEN** the include section of `.compose.auto.yml` is:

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
- **THEN** the `web` service has none of the labels from `compose.yml`, while holo's own labels from `.compose.auto.labels.yml` still apply

#### Scenario: Relative paths in the override

- **GIVEN** `web/compose.local.yml` bind-mounts `./site`
- **WHEN** Compose reads the generated files
- **THEN** the bind source is `web/site` in the stack, the same directory that relative paths in `web/compose.yml` use

#### Scenario: Disabled service with a local override

- **GIVEN** `web` holds `compose.local.yml` and a `.disabled` file
- **WHEN** holo generates the file
- **THEN** `.compose.auto.yml` includes neither of its files

#### Scenario: Symlinked override

- **GIVEN** `web/compose.local.yml` is a symbolic link to a regular file elsewhere in the stack
- **WHEN** holo generates the file
- **THEN** `.compose.auto.yml` includes the link after `web/compose.yml`

#### Scenario: Override that is a directory

- **GIVEN** `web/compose.local.yml` is a directory
- **WHEN** holo generates the file
- **THEN** `.compose.auto.yml` includes `web` as `- ./web/compose.yml`

#### Scenario: Override in the debug log

- **GIVEN** `web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo -v docker config`
- **THEN** the debug line that lists the include for `web` also names `compose.local.yml`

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

### Requirement: Base file and the default network

A base `compose.yml` SHALL be optional. When it sets `networks.default` settings other than `name` and `external`, such as `driver` or `ipam`, `holo docker config` and `holo docker up` SHALL fail with an error that names those settings, but not their values, and says to remove them. Empty values that Compose fills in, such as `ipam: {}`, SHALL NOT count as settings.

#### Scenario: Base file sets a driver

- **GIVEN** the base `compose.yml` sets `networks.default.driver: bridge`
- **WHEN** the user runs `holo docker config`
- **THEN** holo fails with an error that names `driver` and says that holo manages the default network

### Requirement: Labels

When Compose lists one or more services during generation, holo SHALL write `.compose.auto.labels.yml`. That file SHALL give every service that Compose lists the labels `holo.managed: "true"` and `holo.stack: <stack directory name>`, merged with the service's own labels. holo SHALL quote service names and the stack name, and write `$` as `$$`, so Compose never substitutes a variable in them.

#### Scenario: Labels on every service

- **GIVEN** a stack directory named `media` with the service `plex`, whose Compose name is `plex`
- **WHEN** holo generates the files
- **THEN** `.compose.auto.labels.yml` gives `plex` the labels `holo.managed: "true"` and `holo.stack: "media"`
- **AND** `docker ps --filter label=holo.stack=media` finds its container after `up`

#### Scenario: Variable syntax in the stack name

- **GIVEN** a stack directory named `stack${SECRET}`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` holds the directory name exactly, and Compose substitutes nothing

### Requirement: Service listing for labels

holo SHALL keep the old auto and labels files while listing services from a staged auto file. It SHALL list all profiles (`--profile '*'`) and fall back to services active by default on failure. If the list has services, holo SHALL atomically replace the file with labels for those services. If the list is empty or the listing fails, holo SHALL remove the old file. On failure, holo SHALL also log a warning (a debug message in quiet mode) and continue.

#### Scenario: Service behind a profile

- **GIVEN** a service that runs only with the profile `tools`
- **WHEN** holo generates the labels
- **THEN** the labels file labels that service too

#### Scenario: A service was removed

- **GIVEN** the old labels file names a service that the stack no longer defines
- **WHEN** Compose lists the services for labels
- **THEN** the new labels file holds only the services Compose listed, and the new auto file omits the removed service

#### Scenario: No services remain

- **GIVEN** the old labels file exists
- **WHEN** Compose lists no services
- **THEN** holo removes the old labels file

#### Scenario: Interrupted listing

- **GIVEN** the old auto and labels files exist
- **WHEN** a signal stops holo during service listing
- **THEN** both files keep their original bytes

#### Scenario: Services cannot be listed

- **WHEN** both service listings fail
- **THEN** holo warns that it is not labelling containers, removes any old labels file, and runs the command without labels

#### Scenario: Symlinked stack

- **GIVEN** the user is in `prod`, a symlink to a stack directory named `release`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` is `prod`, the same name that Compose gives the project

### Requirement: Safe writes

holo SHALL write `.compose.auto.yml` and `.compose.auto.labels.yml` atomically, through a temporary file and a rename, so Compose never reads a half-written file. A stack directory name that is not UTF-8 SHALL be an error, so two stacks never share a `holo.stack` label.

#### Scenario: Repeated generation

- **WHEN** holo generates the files twice
- **THEN** each file is complete after each run and no temporary file remains

#### Scenario: Publish the generated pair

- **WHEN** service listing finishes
- **THEN** holo replaces or removes the labels file, then immediately renames the staged auto file to `.compose.auto.yml`
- **AND** no Docker command runs between the two updates

#### Scenario: The final auto rename fails

- **WHEN** holo updates the labels file and the final auto rename fails
- **THEN** holo fails the command, attempts to restore the old labels, and removes its staged auto file

#### Scenario: Leftover staged auto file

- **GIVEN** a prior interrupted run left a staged auto file
- **WHEN** holo generates the files
- **THEN** it uses freshly staged content and removes the staged file on completion or on a returned error

### Requirement: Writers of the local override

Generating the Compose files, `up`, `down`, and `config` SHALL never write or change `compose.local.yml`. Only `holo docker override` SHALL write it, when the user runs that command.

#### Scenario: Deploy leaves the override alone

- **GIVEN** `web/compose.local.yml` exists
- **WHEN** the user runs `holo docker up`
- **THEN** the file holds the same bytes, owner, and mode as before

### Requirement: Autoheal label

While `autoheal_label` is set, `.compose.auto.labels.yml` SHALL also give each service the label `<autoheal_label>: "true"`, unless the service sets that label itself in any file Compose merges for it. To read the services' own labels, holo SHALL list them with `config --format json` instead of `config --services`, with the same profile and fallback rules, and SHALL never show that output. While `autoheal_label` is unset, holo SHALL write and run the same as before.

#### Scenario: Label on every service

- **GIVEN** `autoheal_label` is `autoheal`, and the services `redis` and `web` set no `autoheal` label
- **WHEN** holo generates the files
- **THEN** `.compose.auto.labels.yml` gives both `autoheal: "true"` besides `holo.managed` and `holo.stack`

#### Scenario: A service opts out

- **GIVEN** `autoheal_label` is `autoheal`, and `web/compose.local.yml` sets `autoheal: "false"` on `web`
- **WHEN** holo generates the files
- **THEN** `.compose.auto.labels.yml` gives `web` no `autoheal` label, so `web` keeps `autoheal: "false"`

#### Scenario: Autoheal off

- **GIVEN** `autoheal_label` is unset
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the services with `config --services`, and `.compose.auto.labels.yml` holds only `holo.managed` and `holo.stack`

### Requirement: Remove former generated files

When it generates a stack's Compose files, holo SHALL remove regular files named `compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml` from that stack root. It SHALL leave other entries in place, including directories and symbolic links with those names. For each file it removes, holo SHALL log `removed <former name>: holo now writes <new name>`, once a refusal can no longer put the file back.

#### Scenario: Migrate a stack on generation

- **GIVEN** the stack root holds regular files under the three former names
- **WHEN** the user runs `holo docker up`, `holo docker down` or `holo docker config` and generation succeeds
- **THEN** holo removes those files and passes only the new generated names to Compose
- **AND** it logs one line for each removed file, such as `removed compose.auto.yml: holo now writes .compose.auto.yml`

#### Scenario: Nothing left to migrate

- **GIVEN** the stack root holds no file under a former name
- **WHEN** holo generates the stack's Compose files
- **THEN** holo logs no removal line

#### Scenario: Refused command

- **GIVEN** the project folder check of `up` or `down` refuses the stack
- **WHEN** holo puts the former files back
- **THEN** holo logs no removal line

#### Scenario: Keep other stack entries

- **GIVEN** the stack root holds a directory named `compose.auto.yml`, a symbolic link named `compose.auto.labels.yml` and a regular file named `compose.auto.extra.yml`
- **WHEN** holo generates the stack's Compose files
- **THEN** those three entries remain

### Requirement: Staged Compose invocation

Both attempts to list services for labels SHALL run as `docker compose [-f compose.yml] -f .compose.auto.next.yml <args>` from the stack root. The staged auto file SHALL sit beside the final auto file so relative paths and the Compose project name resolve as before. Later commands SHALL omit the staged file.

#### Scenario: Staged listing with a base file

- **GIVEN** a stack with `compose.yml` and stale labels and ingress files
- **WHEN** holo lists services for labels
- **THEN** the command starts with `docker compose -f compose.yml -f .compose.auto.next.yml` and uses the stack root as its working directory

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

### Requirement: Safe writes of generated Compose files

When holo writes a generated Compose file (`.compose.auto.labels.yml`, `.compose.auto.networks.yml`, or `.compose.auto.ingress.yml`), it SHALL write to a new unique temporary file next to the target without opening an existing file or following a symbolic link, and then rename it into place. No temporary file SHALL remain after a write or after a failed write.

#### Scenario: Link at the former temporary path

- **GIVEN** a stack root holds a symbolic link named `..compose.auto.labels.yml.tmp` pointing to another file
- **WHEN** holo generates `.compose.auto.labels.yml`
- **THEN** holo writes `.compose.auto.labels.yml` through a unique temporary file, leaves the linked file unchanged, and leaves no temporary file behind

#### Scenario: Unwritable stack root

- **GIVEN** a stack root where holo cannot create or replace a generated file
- **WHEN** holo writes a generated Compose file
- **THEN** the command fails and leaves no leftover temporary file in the stack root
