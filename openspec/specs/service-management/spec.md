# service-management Specification

## Purpose

Define how users list, enable, disable, and create the services of a stack, so that a change to a service takes effect on the next `holo docker up` and a new service follows holo's conventions.

## Requirements

### Requirement: List services

`holo docker ls` SHALL print one line for each service on stdout, in deployment order (`core` before `app`, each sorted by the byte order of its Compose path), with its state `enabled` or `disabled` padded to a fixed width, followed by the service id.

#### Scenario: Mixed states

- **GIVEN** the services `core/redis` and `app/plex`, where `app/plex` is disabled
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout is:

  ```text
  enabled   core/redis
  disabled  app/plex
  ```

### Requirement: Enable and disable

`holo docker enable <service>` SHALL remove the service's `.disabled` file, and `holo docker disable <service>` SHALL create an empty one, without running `docker`. holo SHALL log that the change applies on the next `holo docker up`. When the service already has the requested state, holo SHALL change nothing and log that.

#### Scenario: Disable a service

- **WHEN** the user runs `holo docker disable plex`
- **THEN** `app/plex/.disabled` exists, and holo logs that `app/plex` is disabled and that `holo docker up` applies the change

#### Scenario: Already disabled

- **GIVEN** `app/plex` is disabled
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo changes nothing and logs that `app/plex` is already disabled

### Requirement: Service names on the command line

`enable` and `disable` SHALL accept a service name or a `group/name` id. A name that matches services in both groups SHALL be an error that lists the matching ids. An unknown service SHALL be an error that points to `holo docker ls`.

#### Scenario: Ambiguous name

- **GIVEN** the services `core/web` and `app/web` exist
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `core/web, app/web`

### Requirement: Create a service from the template

`holo docker new <core|app> <name> --image <image>` SHALL create `<group>/<name>/compose.yml` from holo's template and log its path. The name SHALL be a lowercase DNS label: 1 to 63 lowercase letters, digits, and `-`, starting and ending with a letter or digit, so `<name>.internal` is a valid hostname. holo SHALL refuse a name whose directory exists in either group of this stack or of another registered stack, and SHALL never overwrite a file.

#### Scenario: New app service

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `app/whoami/compose.yml` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   app/whoami`

#### Scenario: Name used in the other group

- **GIVEN** `core/web` exists
- **WHEN** the user runs `holo docker new app web --image nginx:1.27`
- **THEN** holo fails with an error that `core/web` already exists, because Compose would merge the two services

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `app/web`
- **WHEN** the user runs `holo docker new app web --image nginx:1.27` in another stack
- **THEN** holo fails with an error that `web` already exists in the stack `media`, because stacks share their networks, and creates nothing

#### Scenario: Name that is not a hostname label

- **WHEN** the user runs `holo docker new app web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

### Requirement: Image reference check

`holo docker new` SHALL check the image with a basic reference check of `[registry[:port]/]path[:tag][@algorithm:digest]`, such as `nginx:1.27`, `ghcr.io/owner/app:v1`, or `registry:5000/app@sha256:<digest>`. The check SHALL catch typos such as an empty tag or upper-case letters in the path, not every invalid reference.

#### Scenario: Empty tag

- **WHEN** the user runs `holo docker new app web --image nginx:`
- **THEN** holo fails with an error that `nginx:` is not an image reference, and creates nothing

### Requirement: Template content

The template SHALL define one service of that name, with every value quoted. The service SHALL use the given image, the service name as `container_name`, `<name>.internal` as `hostname`, and `restart: unless-stopped`. It SHALL run as `${HOLO_UID}:${HOLO_GID}`, set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback, and bind-mount `${HOLO_DATA_DIR}/<name>` to `/config` in the long volume syntax.

#### Scenario: Data path with a colon

- **GIVEN** `data_dir` is `/srv/a:b`
- **WHEN** Compose reads the new service
- **THEN** the bind source stays `/srv/a:b/<name>`, because the long volume syntax has no `:` separator

#### Scenario: Internal hostname

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` sets `hostname: "whoami.internal"`
- **AND** another stack's container on the same network reaches it as `whoami.internal`

### Requirement: Template guidance

The template SHALL stop Compose with the hint `run holo config set uid <uid>` or `run holo config set gid <gid>` while `uid` or `gid` is unset. Its comments SHALL say that holo adds its labels, its network, and missing bind-mount paths at deploy time, that the file is the user's to edit, and that changes for one host only belong in `compose.local.yml` next to it.

#### Scenario: Preferences not set yet

- **GIVEN** `uid` and `gid` are not set
- **WHEN** the user runs `holo docker config` after `holo docker new`
- **THEN** Compose fails with the hint `run holo config set uid <uid>`

#### Scenario: Pointer to the local override

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** the comments in `app/whoami/compose.yml` name `compose.local.yml` as the place for changes on one host
- **AND** holo creates no `compose.local.yml`

### Requirement: Ingress options for new services

`holo docker new` SHALL accept either `--public` or `--private`, each together with `--port <port>`, where the port is a number from 1 to 65535. With them, the template SHALL also hold the labels `holo.ingress` and `holo.port`, quoted, and a comment that points to the README and to `compose.local.yml`. holo SHALL refuse both options together, either option without `--port`, and `--port` alone. Without these options the template SHALL stay as it is.

#### Scenario: New public service

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10 --public --port 80`
- **THEN** `app/whoami/compose.yml` holds `holo.ingress: "public"` and `holo.port: "80"` under the service's `labels`

#### Scenario: Missing port

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10 --private`
- **THEN** holo fails with an error that `--private` needs `--port`, and creates nothing

#### Scenario: No ingress options

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** the template has no `labels` section
