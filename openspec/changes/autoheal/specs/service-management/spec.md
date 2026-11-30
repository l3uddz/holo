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

### Requirement: Set and remove labels and variables

`--label KEY=VALUE` and `--env KEY=VALUE` SHALL set a label or an environment variable under the service in `compose.local.yml`, creating the file when it is missing. `--unset-label KEY` and `--unset-env KEY` SHALL remove that entry. Each flag MAY repeat. With any of them, holo SHALL open no editor. The flags SHALL write under the Compose service whose name is the service directory's name, unless `--compose-service` names another.

#### Scenario: First label

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label holo.ingress=private`
- **THEN** `app/web/compose.local.yml` sets the label `holo.ingress` to `private` for the service `web`
- **AND** `holo docker config` includes it after `app/web/compose.yml`

#### Scenario: Override value wins

- **GIVEN** `app/web/compose.yml` sets the label `dockflare.enable` to `false`
- **WHEN** the user runs `holo docker override web --label dockflare.enable=true`
- **THEN** the deployed service has the label `dockflare.enable` set to `true`

#### Scenario: Several flags

- **WHEN** the user runs `holo docker override web --label a=1 --env TZ=UTC --unset-label b`
- **THEN** holo sets the label `a` and the variable `TZ`, removes the label `b`, and writes the file once

### Requirement: Hints that name the service

Every hint of `override` SHALL name the service by its `group/name` id, with the stack option the user gave (`--stack <name>` or `--dir <path>`, quoted for the shell when needed), so the user can copy the command. When only the change breaks the stack, the hint SHALL also name the Compose service the flags wrote under, and say to give the right name with `--compose-service` or to use the editor form.

#### Scenario: Different Compose service name

- **GIVEN** `app/media/compose.yml` defines the Compose service `plex`, and no service `media`
- **WHEN** the user runs `holo docker --stack home override media --label a=1`
- **THEN** validation fails, holo removes the file it created, and its error names the Compose service `media`, `--compose-service`, and `holo docker --stack home override app/media`

## ADDED Requirements

### Requirement: Autoheal template services

The `autoheal` template SHALL define the services `<name>`, which runs autoheal, and `<name>-socket-proxy`, both with `restart: unless-stopped` and on an internal network `<name>_internal` with no route outside the host. Neither SHALL publish a port.

#### Scenario: New autoheal service

- **WHEN** the user runs `holo docker new core autoheal --template autoheal`
- **THEN** `core/autoheal/compose.yml` defines `autoheal` and `autoheal-socket-proxy` on the internal network `autoheal_internal`

### Requirement: Autoheal service

The `<name>` service SHALL run `willfarrell/autoheal` pinned by digest, as `65534:65534`, with a read-only root filesystem, no capabilities, `no-new-privileges`, and no bind mount. It SHALL set `AUTOHEAL_CONTAINER_LABEL` from `HOLO_AUTOHEAL_LABEL`, and SHALL stop Compose with the hint `run holo config set autoheal_label autoheal` while that is unset. It SHALL reach Docker only as `DOCKER_SOCK=tcp://<name>-socket-proxy:2375`.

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

After `holo docker new` with the `autoheal` template, holo SHALL log the next steps as a note and its details: set `holo config set autoheal_label autoheal`; run `holo docker up` for each stack, which recreates its containers with the label; opt a service out with `holo docker override <service> --label autoheal=false`, and a helper service by adding `--compose-service <name>`; and note that autoheal restarts only containers with a healthcheck.

#### Scenario: Next steps

- **WHEN** the user runs `holo docker new core autoheal --template autoheal`
- **THEN** stderr shows `· next steps for autoheal:` and the numbered steps below it, which name `holo config set autoheal_label autoheal` and the healthcheck

### Requirement: Compose service of an override

`holo docker override <service> --compose-service <name>` SHALL make the edit flags write under the Compose service `<name>` in the service directory's `compose.local.yml`, and the log lines SHALL name it. Before it selects a stack, holo SHALL refuse the option without an edit flag, and a name outside `[a-zA-Z0-9][a-zA-Z0-9_.-]*`. A name that the stack does not define SHALL fail the check after the edit, so holo restores the file.

#### Scenario: Helper service opts out

- **GIVEN** `core/dockflare/compose.yml` defines `dockflare` and `dockflare-redis`, and `compose.local.yml` sets a label of `dockflare`
- **WHEN** the user runs `holo docker override dockflare --compose-service dockflare-redis --label autoheal=false`
- **THEN** `core/dockflare/compose.local.yml` sets the label `autoheal` to `false` for `dockflare-redis` and keeps the label of `dockflare`
- **AND** stderr shows `set label autoheal of dockflare-redis in core/dockflare`

#### Scenario: Compose service without an edit flag

- **WHEN** the user runs `holo docker override dockflare --compose-service dockflare-redis`
- **THEN** holo fails with an error that names `--compose-service` and the edit flags, opens no editor, and writes nothing

#### Scenario: Invalid Compose service name

- **WHEN** the user runs `holo docker override dockflare --compose-service "a b" --label a=1`
- **THEN** holo fails with an error that names `--compose-service`, and writes nothing

#### Scenario: Compose service the stack does not define

- **GIVEN** no service of the stack is named `redis`
- **WHEN** the user runs `holo docker override dockflare --compose-service redis --label a=1`
- **THEN** the check fails, holo leaves `compose.local.yml` as it was, and the error names the Compose service `redis` and `--compose-service`
