## MODIFIED Requirements

### Requirement: Template option

`holo docker new <core|app> <name> --template <template>` SHALL create `<group>/<name>/compose.yml` from that built-in template, with the same name checks as `--image`. The templates are `dockflare`, `caddy` and `autoheal`. holo SHALL need exactly one of `--image` and `--template`. holo SHALL refuse `--template` together with `--image`, `--port`, or an ingress option, and an unknown template with an error that lists the known ones. Each refusal SHALL exit with a non-zero code and create nothing.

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
- **THEN** holo fails with an error that names `dockflare`, `caddy` and `autoheal` as the possible values, and creates nothing

## ADDED Requirements

### Requirement: Autoheal template services

The `autoheal` template SHALL define the services `<name>`, which runs autoheal, and `<name>-socket-proxy`, both with `restart: unless-stopped` and on an internal network `<name>_internal` with no route outside the host. Neither SHALL publish a port.

#### Scenario: New autoheal service

- **WHEN** the user runs `holo docker new core autoheal --template autoheal`
- **THEN** `core/autoheal/compose.yml` defines `autoheal` and `autoheal-socket-proxy` on the internal network `autoheal_internal`

### Requirement: Autoheal service

The `<name>` service SHALL run `willfarrell/autoheal` pinned by digest, as `65534:65534`, with a read-only root filesystem, no capabilities, `no-new-privileges`, and no bind mount. It SHALL set `AUTOHEAL_CONTAINER_LABEL` from `HOLO_AUTOHEAL_LABEL`, and SHALL stop Compose with the hint `run holo config set autoheal_label autoheal` while that is unset. It SHALL reach Docker only as `DOCKER_SOCK=tcp://<name>-socket-proxy:2375`, and SHALL set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback.

#### Scenario: Preference unset

- **GIVEN** `autoheal_label` is unset
- **WHEN** the user runs `holo docker up` with an autoheal service
- **THEN** Compose stops with `run holo config set autoheal_label autoheal`

### Requirement: Autoheal socket proxy

The `<name>-socket-proxy` service SHALL run `wollomatic/socket-proxy` as `65534:${HOLO_DOCKER_GID}`, read-only, without capabilities and with `no-new-privileges`, with the Docker socket mounted read-only. It SHALL accept connections only from `<name>`, and SHALL allow only `GET /containers/json` and `POST /containers/<id>/restart`, each with an optional API version prefix. It SHALL refuse every other call.

#### Scenario: Allowed calls

- **WHEN** autoheal lists unhealthy containers and restarts one through the proxy
- **THEN** the proxy forwards both calls, and refuses any other, such as `GET /containers/<id>/logs`

### Requirement: Next steps after an autoheal template

After `holo docker new` with the `autoheal` template, holo SHALL log the next steps as a note and its details: set `holo config set autoheal_label autoheal`, run `holo docker up` for each stack so its containers get the label, opt a service out with `holo docker override <service> --label autoheal=false`, and keep in mind that autoheal restarts only containers with a healthcheck.

#### Scenario: Next steps

- **WHEN** the user runs `holo docker new core autoheal --template autoheal`
- **THEN** stderr shows `· next steps for autoheal:` and the numbered steps below it, which name `holo config set autoheal_label autoheal` and the healthcheck
