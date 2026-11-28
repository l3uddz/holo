# Spec Delta

## MODIFIED Requirements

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

## ADDED Requirements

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
