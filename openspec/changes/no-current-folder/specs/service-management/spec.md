# Spec Delta

## MODIFIED Requirements

### Requirement: Create a service from the template

`holo docker new [<stack>/]<name> --image <image> [--core]` SHALL create `app/<name>/compose.yml`, or `core/<name>/compose.yml` with `--core`, from holo's template in that registered stack, and log its path. Without `<stack>/`, holo SHALL use the only registered stack, or fail with the registered names when there are several. The name SHALL be a lowercase DNS label. holo SHALL refuse a name whose directory exists in either group of any registered stack, and SHALL never overwrite a file.

#### Scenario: New app service

- **GIVEN** the only registered stack is `media`
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `app/whoami/compose.yml` in `media` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   app/whoami`

#### Scenario: Stack named in the address

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `app/plex/compose.yml` in `media`

#### Scenario: Several stacks and none named

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo docker new <stack>/plex` and the registered names `base, media`, and creates nothing

#### Scenario: Core service

- **WHEN** the user runs `holo docker new media/db --core --image postgres:17`
- **THEN** holo creates `core/db/compose.yml` in `media`

#### Scenario: Group in the address

- **WHEN** the user runs `holo docker new core/db --image postgres:17`, or `holo docker new media/core/db --image postgres:17`
- **THEN** holo fails with an error that says to use `--core`, and creates nothing

#### Scenario: Name used in the other group

- **GIVEN** `core/web` exists in `media`
- **WHEN** the user runs `holo docker new media/web --image nginx:1.27`
- **THEN** holo fails with an error that `core/web` already exists, because Compose would merge the two services

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `app/web`
- **WHEN** the user runs `holo docker new base/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists in the stack `media`, because stacks share their networks, and creates nothing

#### Scenario: Name that is not a hostname label

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

### Requirement: Image reference check

`holo docker new` SHALL check the image with a basic reference check of `[registry[:port]/]path[:tag][@algorithm:digest]`, such as `nginx:1.27`, `ghcr.io/owner/app:v1`, or `registry:5000/app@sha256:<digest>`. The check SHALL catch typos such as an empty tag or upper-case letters in the path, not every invalid reference.

#### Scenario: Empty tag

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web --image nginx:`
- **THEN** holo fails with an error that `nginx:` is not an image reference, and creates nothing

### Requirement: Template content

The template that `--image` uses SHALL define one service of that name, with every value quoted. The service SHALL use the given image, the service name as `container_name`, `<name>.internal` as `hostname`, and `restart: unless-stopped`. It SHALL run as `${HOLO_UID}:${HOLO_GID}`, set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback, and bind-mount `${HOLO_DATA_DIR}/<name>` to `/config` in the long volume syntax.

#### Scenario: Data path with a colon

- **GIVEN** `data_dir` is `/srv/a:b`
- **WHEN** Compose reads the new service
- **THEN** the bind source stays `/srv/a:b/<name>`, because the long volume syntax has no `:` separator

#### Scenario: Internal hostname

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` sets `hostname: "whoami.internal"`
- **AND** another stack's container on the same network reaches it as `whoami.internal`

### Requirement: Template guidance

The template SHALL stop Compose with the hint `run holo config set uid <uid>` or `run holo config set gid <gid>` while `uid` or `gid` is unset. Its comments SHALL say that holo adds its labels, its network, and missing bind-mount paths at deploy time, that the file is the user's to edit, and that changes for one host only belong in `compose.local.yml` next to it.

#### Scenario: Preferences not set yet

- **GIVEN** `uid` and `gid` are not set
- **WHEN** the user runs `holo docker config` after `holo docker new`
- **THEN** Compose fails with the hint `run holo config set uid <uid>`

#### Scenario: Pointer to the local override

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** the comments in `app/whoami/compose.yml` name `compose.local.yml` as the place for changes on one host
- **AND** holo creates no `compose.local.yml`

### Requirement: Ingress options for new services

`holo docker new` SHALL accept one of `--public <port>`, `--private <port>`, and `--direct <port>`, where the port is a number from 1 to 65535. With one of them, the template SHALL also hold the labels `holo.ingress` and `holo.port`, quoted, and a comment that points to the README and to `compose.local.yml`. holo SHALL refuse two of these options together, and any of them without a port. Without them the template SHALL stay as it is.

#### Scenario: New public service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10 --public 80`
- **THEN** `app/whoami/compose.yml` holds `holo.ingress: "public"` and `holo.port: "80"` under the service's `labels`

#### Scenario: New direct service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new media --image plexinc/pms-docker:1.41.0 --direct 32400`
- **THEN** `app/media/compose.yml` holds `holo.ingress: "direct"` and `holo.port: "32400"` under the service's `labels`

#### Scenario: Missing port

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10 --private`
- **THEN** holo fails with a usage error that `--private` needs a value, and creates nothing

#### Scenario: Two routes

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10 --public 80 --direct 80`
- **THEN** holo fails with a usage error that names both options, and creates nothing

#### Scenario: No ingress options

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** the template has no `labels` section

### Requirement: Template option

`holo docker new [<stack>/]<name> --template <template>` SHALL create `core/<name>/compose.yml` from that built-in template, with the same stack choice and name checks as `--image`. The templates are `dockflare`, `caddy` and `autoheal`. holo SHALL need exactly one of `--image` and `--template`. holo SHALL refuse `--template` together with `--image` or a route option, and an unknown template with an error that lists the known ones. Each refusal SHALL exit with a non-zero code and create nothing.

#### Scenario: New service from a built-in template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo creates `core/dockflare/compose.yml` from the Dockflare template
- **AND** `holo docker ls` shows `enabled   core/dockflare`

#### Scenario: Neither image nor template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web`
- **THEN** holo fails with a usage error that names `--image` and `--template` as the missing arguments, and creates nothing

#### Scenario: Template with an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare --image nginx:1.27`
- **THEN** holo fails with a usage error that names `--template` and `--image`, exits with code 2, and creates nothing

#### Scenario: Template with an ingress option

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare` with one of `--public 5000`, `--private 5000` or `--direct 5000`
- **THEN** holo fails with a usage error that names `--template` and that option, exits with code 2, and creates nothing

#### Scenario: Unknown template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new proxy --template traefik`
- **THEN** holo fails with an error that names `dockflare`, `caddy` and `autoheal` as the possible values, and creates nothing

### Requirement: Dockflare template services

The Dockflare template for the name `<name>` SHALL define four services: `<name>` (Dockflare), `<name>-redis`, `<name>-socket-proxy`, and `<name>-cloudflared`. Each SHALL use its service name as `container_name`, `restart: unless-stopped`, and an image pinned to a version tag, never `latest` or `stable`. Every value SHALL be quoted. The template SHALL define no named volumes.

#### Scenario: Services of a new Dockflare stack

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** `core/dockflare/compose.yml` defines the services `dockflare`, `dockflare-redis`, `dockflare-socket-proxy`, and `dockflare-cloudflared`
- **AND** no image in it ends in `:latest` or `:stable`
- **AND** it has no top-level `volumes` section

#### Scenario: Other name

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new tunnel --template dockflare`
- **THEN** `core/tunnel/compose.yml` defines the services `tunnel`, `tunnel-redis`, `tunnel-socket-proxy`, and `tunnel-cloudflared`

### Requirement: Dockflare service

The `<name>` service SHALL run Dockflare in external mode (`USE_EXTERNAL_CLOUDFLARED=true`), as `${HOLO_UID}:${HOLO_GID}`, without a `hostname` of its own, because Dockflare finds its own container by its hostname, and SHALL set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback. It SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/app/data` in the long volume syntax, and SHALL reach Redis and the Docker API through the template's `<name>-redis` and `<name>-socket-proxy` services.

#### Scenario: Data path

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `core/dockflare`
- **THEN** holo creates `/srv/data/dockflare` if it is missing, and Dockflare keeps its encrypted configuration and its key there

#### Scenario: Backends

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the `dockflare` service sets `REDIS_URL` to `redis://dockflare-redis:6379/0` and `DOCKER_HOST` to `tcp://dockflare-socket-proxy:2375`

### Requirement: Dockflare UI route

The `<name>` service SHALL carry Dockflare's route labels with the route turned on and public: `dockflare.enable: "true"`, `dockflare.hostname: "<name>.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://<name>:5000"`, and `dockflare.access.groups: "public-default-bypass"`, whatever `dockflare_public_group` is. `holo docker new --template dockflare` SHALL fail, and create nothing, while `public_domain` is unset.

#### Scenario: New service

- **GIVEN** `public_domain` is `example.com`, and one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the `dockflare` service in `core/dockflare/compose.yml` has the label `dockflare.enable: "true"`
- **AND** it has the labels `dockflare.hostname: "dockflare.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Host without a public domain

- **GIVEN** `public_domain` is unset, and one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo fails with an error that names `holo config set public_domain`
- **AND** `core/dockflare` does not exist

#### Scenario: Route turned on

- **GIVEN** `public_domain` is `example.com`, and `dockflare_public_group` is `public-sso`
- **WHEN** the user runs `holo docker config` for a stack with `core/dockflare` and no `compose.local.yml`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Domain unset later

- **GIVEN** the stack has `core/dockflare`, `TUNNEL_TOKEN` and `TUNNEL_ID` are stored, and `public_domain` is unset
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo config set public_domain <domain>`

#### Scenario: Route made private

- **GIVEN** `public_domain` is `example.com`
- **WHEN** the user runs `holo docker override dockflare --label dockflare.access.groups=authenticated-default`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "authenticated-default"`

#### Scenario: Login before the UI

- **GIVEN** the stack is up and the setup wizard is done
- **WHEN** a browser opens `https://dockflare.example.com`
- **THEN** it gets Dockflare's own login page, and the Dockflare UI only after a login

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set`, make `${HOLO_DATA_DIR}/<name>` writable, run `holo docker up <stack>`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, then use the UI at `https://<name>.<public_domain>`, and optionally run `holo docker access <name> --email <you>`. The lines SHALL name no secret.

#### Scenario: Created from the template

- **GIVEN** `public_domain` is `example.com`, and `base` is the only registered stack
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo docker up base`, and `https://dockflare.example.com`
- **AND** an `info` line names `holo docker access dockflare --email`

### Requirement: Socket proxy user

`<name>-socket-proxy` SHALL run as `65534:${HOLO_DOCKER_GID}`, so that it opens the Docker socket through the socket's group and not as root. When Compose resolves `HOLO_DOCKER_GID` as unset or empty, Compose SHALL stop with the hint `run holo config set docker_gid <gid>`.

#### Scenario: Detected GID

- **GIVEN** `holo docker new dockflare --template dockflare` created the service, `docker_gid` is unset, and holo detects the GID 989
- **WHEN** Compose resolves the stack for `holo docker config`
- **THEN** `dockflare-socket-proxy` has the user `65534:989`

#### Scenario: No GID

- **GIVEN** `holo docker new dockflare --template dockflare` created the service, holo detects no GID, and `docker_gid` is unset
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo config set docker_gid <gid>`

### Requirement: Managed template files

A file from `holo docker new --template` SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`, then an LF. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that LF. The next line SHALL say that holo manages the file, that its header decides how holo renders it, and that changes belong in `compose.local.yml`. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the first line of `core/dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: No header for an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` does not start with `# holo-template:`

### Requirement: Caddy template services

The Caddy template for the name `<name>` SHALL define two services: `<name>` (caddy-docker-proxy) and `<name>-socket-proxy`. Each SHALL use its service name as `container_name`, `restart: unless-stopped`, and an image pinned to a version tag. Every value SHALL be quoted. The template SHALL define no named volumes, and one network, `<name>_internal`, with `internal: true`.

#### Scenario: Services of a new Caddy service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `core/caddy/compose.yml` defines the services `caddy` and `caddy-socket-proxy`, the network `caddy_internal` with `internal: true`, and no top-level `volumes` section
- **AND** no image in it ends in `:latest` or `:stable`

### Requirement: Caddy admin API and secrets

The `<name>` service SHALL set `CADDY_ADMIN` to `off`, so that Caddy's admin API is off unless a `holo.caddy` label sets Caddy's `admin` option. Its environment SHALL hold no secret, because labels from any container or image on the host can read it through Caddy's templates.

#### Scenario: Admin API off

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** the `caddy` service in `core/caddy/compose.yml` sets `CADDY_ADMIN: "off"` and no token, password, or key

### Requirement: Caddy socket proxy hardening

`<name>-socket-proxy` SHALL have a read-only root filesystem, drop every capability, and set `no-new-privileges`.

#### Scenario: Hardened proxy

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `caddy-socket-proxy` in `core/caddy/compose.yml` has `read_only: true`, `cap_drop: ["ALL"]`, and `security_opt: ["no-new-privileges:true"]`

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80, TCP 443, and UDP 443 to this host, create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, set `public_ip` and give the token `Zone: DNS: Edit` so that `up` creates the DNS records, or else create a DNS-only record by hand for each direct hostname, run `holo docker up <stack>`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **GIVEN** `base` is the only registered stack
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `install -d -o`, `public_ip`, `Zone: DNS: Edit`, a DNS-only record, `holo docker up base`, and `holo.ingress: direct`

### Requirement: Autoheal template services

The `autoheal` template SHALL define the services `<name>`, which runs autoheal, and `<name>-socket-proxy`, both with `restart: unless-stopped` and on an internal network `<name>_internal` with no route outside the host. Neither SHALL publish a port.

#### Scenario: New autoheal service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** `core/autoheal/compose.yml` defines `autoheal` and `autoheal-socket-proxy` on the internal network `autoheal_internal`

### Requirement: Next steps after an autoheal template

After `holo docker new` with the `autoheal` template, holo SHALL log the next steps as a note and its details: set `holo config set autoheal_label autoheal`; run `holo docker up`, which recreates the containers of every stack with the label; opt a service out with `holo docker override <service> --label autoheal=false`, and a helper service by adding `--compose-service <name>`; and note that autoheal restarts only containers with a healthcheck.

#### Scenario: Next steps

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** stderr shows `· next steps for autoheal:` and the numbered steps below it, which name `holo config set autoheal_label autoheal` and the healthcheck

### Requirement: Caddy without a healthcheck

The Caddy service of the Caddy template SHALL have no healthcheck, because its image holds no program that can ask Caddy whether it serves while its admin API is off. Its socket proxy SHALL have one.

#### Scenario: Caddy template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `core/caddy/compose.yml` gives `caddy-socket-proxy` a healthcheck, and `caddy` none

### Requirement: Docker names of template networks

Every network that a built-in template declares SHALL have the Docker name `holo_` followed by its key, such as `holo_dockflare_internal` for the key `dockflare_internal`, whatever the stack's folder or Compose project is called. The keys SHALL stay `<name>_internal` and `<name>_egress`, so overrides and the networks of services keep working. The shared networks SHALL keep the names of their preferences.

#### Scenario: Dockflare in a stack named base

- **GIVEN** the stack folder `base` with `core/dockflare` and `core/autoheal` from their templates
- **WHEN** the user runs `holo docker up`
- **THEN** Docker has the networks `holo_dockflare_internal`, `holo_dockflare_egress` and `holo_autoheal_internal`, and none named `base_dockflare_internal`, `base_dockflare_egress` or `base_autoheal_internal`

#### Scenario: A service in another stack is routed

- **GIVEN** the core stack runs Dockflare, and the stack `media` has `app/plex` with a public route
- **WHEN** the user runs `holo docker up media`
- **THEN** `plex` joins `docker_network` and `tunnel_network` as before, and no network of Dockflare's template

### Requirement: Service names on the command line

`enable`, `disable`, `override`, and `access` SHALL take a service address: `<name>`, `<group>/<name>`, `<stack>/<name>`, or `<stack>/<group>/<name>`, where `<group>` is `core` or `app`. holo SHALL look in the named registered stack, or in every one. An unknown stack SHALL fail with the registered names, several matches with their full ids, and an unknown service with a pointer to `holo docker ls` and each stack that holo could not read.

#### Scenario: Service in another stack

- **GIVEN** the stacks `base` and `media` are registered, and `media` has `app/plex`
- **WHEN** the user runs `holo docker disable plex` in any folder
- **THEN** holo disables `app/plex` in `media`

#### Scenario: Ambiguous name

- **GIVEN** the stack `media` has the services `core/web` and `app/web`
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `media/core/web, media/app/web`

#### Scenario: Full id

- **GIVEN** the stack `media` has the services `core/web` and `app/web`
- **WHEN** the user runs `holo docker enable media/app/web`
- **THEN** holo enables `app/web` in `media`

#### Scenario: Unknown stack

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker enable nosuch/plex`
- **THEN** holo fails with an error that no stack is named `nosuch`, lists `base, media`, and changes nothing

#### Scenario: Service behind a missing stack

- **GIVEN** the stacks `base` and `media` are registered, and the directory of `media` is missing
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo fails with an error that it found no service `plex` and could not read the stack `media`

#### Scenario: Unknown service for an override

- **WHEN** the user runs `holo docker override nosuch --label a=b`
- **THEN** holo fails with an error that points to `holo docker ls`, and writes no file

### Requirement: Enable and disable

`holo docker enable <service>` SHALL remove the service's `.disabled` file, and `holo docker disable <service>` SHALL create an empty one, without running `docker`. holo SHALL log the service's full id and that `holo docker up <stack>` applies the change. When the service already has the requested state, holo SHALL change nothing and log that.

#### Scenario: Disable a service

- **GIVEN** the registered stack `media` has `app/plex`
- **WHEN** the user runs `holo docker disable plex`
- **THEN** `app/plex/.disabled` exists, and holo logs that `media/app/plex` is disabled and that `holo docker up media` applies the change

#### Scenario: Already disabled

- **GIVEN** `app/plex` of `media` is disabled
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo changes nothing and logs that `media/app/plex` is already disabled

### Requirement: Arguments that may hold a value

An error about an argument of `override` SHALL never show an argument that may hold a value: one without `=` or starting with `-`, the argument of an unset, or an argument after the service. It SHALL name the flag instead. Such an error SHALL come before holo selects a stack or reads any of its files.

#### Scenario: Unset of an assignment

- **WHEN** the user runs `holo docker override web --unset-env A=example-value`
- **THEN** holo fails with an error that an argument of `--unset-env` is not a valid variable name, and stderr holds no `example-value`

#### Scenario: Value that looks like a flag

- **WHEN** the user runs `holo docker override web --env --example-value`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, and stderr holds no `example-value`

#### Scenario: Stray argument

- **WHEN** the user runs `holo docker override web --env A=1 example-value`
- **THEN** holo fails with an error that the command takes one service, and stderr holds no `example-value`

#### Scenario: Flag-shaped assignment

- **WHEN** the user runs `holo docker override web --env --example-value=abc`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, not a flag, and stderr holds no `example-value`

#### Scenario: Unset given twice

- **WHEN** the user runs `holo docker override web --unset-env A_B --unset-env A_B`
- **THEN** holo fails with an error that `--unset-env` names the same key more than once, without naming the key

#### Scenario: Before the stack

- **GIVEN** no stack is registered
- **WHEN** the user runs `holo docker override web junk`
- **THEN** holo fails with the error about the stray argument, not about the registry

#### Scenario: Numeric label key

- **WHEN** the user runs `holo docker override web --label 001=x`
- **THEN** the file sets the label `"001"`, and Compose reads its key as a string

#### Scenario: Value with quotes

- **WHEN** the user runs `holo docker override web --label 'note=say "hi"'`
- **THEN** the deployed service has the label `note` set to `say "hi"`

#### Scenario: Same key twice

- **WHEN** the user runs `holo docker override web --label a=1 --unset-label a`
- **THEN** holo fails with an error that `a` is given more than once, and writes no file

### Requirement: Hints that name the service

Every hint of `override` SHALL name the service by its full id `<stack>/<group>/<name>`, so the user can copy the command. When only the change breaks the stack, the hint SHALL also name the Compose service the flags wrote under, and say to give the right name with `--compose-service` or to use the editor form.

#### Scenario: Different Compose service name

- **GIVEN** `app/media/compose.yml` of the stack `home` defines the Compose service `plex`, and no service `media`
- **WHEN** the user runs `holo docker override media --label a=1`
- **THEN** validation fails, holo removes the file it created, and its error names the Compose service `media`, `--compose-service`, and `holo docker override home/app/media`

### Requirement: Check after an editor session

After the editor exits with code 0, holo SHALL look at the path again. New bytes, in a regular file or a link to one, SHALL be validated as `holo docker config` does, and a removed file SHALL be validated as a stack without the override. Unchanged bytes need no check. Another file type, or a link to a missing file, SHALL be an error without validation. When validation fails, holo SHALL keep the file, fail, and say to run `holo docker override <stack>/<group>/<name>` again.

#### Scenario: Invalid edit

- **GIVEN** the user saves a `compose.local.yml` that Compose rejects
- **WHEN** the editor exits
- **THEN** holo keeps the file, prints Compose's error, says to run `holo docker override <stack>/app/web` again, and exits with a non-zero code

#### Scenario: Valid edit

- **WHEN** the user saves a valid change and the editor exits
- **THEN** holo logs `configuration is valid` and says to run `holo docker up <stack>` to apply it

#### Scenario: Editor saves through a rename

- **GIVEN** `app/web/compose.local.yml` exists
- **WHEN** the editor saves by writing a new file and renaming it over the old one
- **THEN** holo reads the new file and validates the stack

#### Scenario: Editor retargets a linked directory

- **GIVEN** `app/web` is a link to a directory without `compose.local.yml`
- **WHEN** the editor points the link at another directory, whose `compose.local.yml` Compose rejects
- **THEN** holo removes the skeleton it created in the first directory, validates the file the path now leads to, and fails

#### Scenario: Link to a missing file

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the editor replaces the skeleton with a link to a missing file
- **THEN** holo fails with an error that the path is a link to a missing file, and runs no `docker` command

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a file it cannot edit line by line, and write nothing. It edits only a block map of one-line entries under `labels` or `environment`, without links, tabs in indentation, document markers, `|+` or `>+` scalars, merge keys, anchors, aliases, tags, or escapes it can't read around the service. The error SHALL name the file, a line number, and the reason, never the line's text, and SHALL point to the editor form.

#### Scenario: Labels as a list

- **GIVEN** `compose.local.yml` lists the labels of `web` as `- a=1`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and says to run `holo docker override <stack>/app/web`, and the file is unchanged

#### Scenario: Reset tag

- **GIVEN** `compose.local.yml` sets `labels: !reset {}` for `web`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Inherited labels

- **GIVEN** the service `web` in `compose.local.yml` holds `<<: *defaults`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Repeated key

- **GIVEN** `compose.local.yml` sets the label `a` twice for `web`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Linked file or directory

- **GIVEN** `app/web/compose.local.yml`, or the directory `app/web`, is a symbolic link
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the link and says to use `holo docker override <stack>/app/web`, and writes nothing

#### Scenario: Several documents

- **GIVEN** `compose.local.yml` holds a `---` line
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar that keeps its trailing lines

- **GIVEN** another service in `compose.local.yml` holds `command: |+`, or `TEXT: !!str |+` under its `environment`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. When validation fails, holo SHALL restore the file it changed, or remove the file it created, while the file is still what holo wrote. Then it SHALL validate the stack again in the same way, so the generated `compose.auto*.yml` match the file as it is, and fail.

#### Scenario: The change breaks the stack

- **GIVEN** `app/web` has no `compose.local.yml`, and Compose rejects the stack only with the new label
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `app/web/compose.local.yml`, logs that it checks the stack again without the change, and fails with an error that the change makes the stack's configuration invalid
- **AND** the generated files are the ones `holo docker config` writes for the stack without the change

#### Scenario: Validation fails with tunnel routes

- **GIVEN** the stack has tunnel routes, and only the check of the edit fails
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and `compose.auto.ingress.yml` again holds the stack's routes

#### Scenario: The stack fails without the change too

- **GIVEN** Compose rejects the stack with or without the change
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and fails with an error that the stack's configuration is invalid also without the change, which says to run `holo docker config <stack>` to see why
- **AND** the generated files are the ones that a failed `holo docker config` leaves, so `compose.auto.ingress.yml` may be missing

### Requirement: Rollback that cannot finish

When the file changed again after holo wrote it, holo SHALL leave it alone, still validate the stack again, and fail with an error that it could not restore the file, which says to run `holo docker config <stack>` once it is fixed.

#### Scenario: File changed during validation

- **GIVEN** another program rewrites `compose.local.yml` while holo validates the stack, and validation fails
- **WHEN** holo rolls back
- **THEN** holo keeps the other program's file, and fails with an error that names `compose.local.yml`

### Requirement: Override file left empty

When an unset leaves nothing but blank lines in `compose.local.yml`, holo SHALL delete the file, log `removed <path>: nothing was left in it`, and still log the hint to run `holo docker up <stack>`. When the check after the edit fails, holo SHALL create the file again with its old contents, unless another file appeared at its path meanwhile.

#### Scenario: Override removed in full

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label a=1`, then `holo docker override web --unset-label a`
- **THEN** `app/web/compose.local.yml` no longer exists, and holo logs that it removed it and that `holo docker up <stack>` applies the change

#### Scenario: Check fails after the delete

- **GIVEN** `compose.local.yml` sets only the label `a` of `web`, and the stack's check fails without the file
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails, and `compose.local.yml` exists again with its old contents
