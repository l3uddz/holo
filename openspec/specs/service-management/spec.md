# service-management Specification

## Purpose

Define how users list, enable, disable, and create the services of a stack, so that a change to a service takes effect on the next `holo docker up` and a new service follows holo's conventions.

## Requirements

### Requirement: List services

`holo docker ls` SHALL print one line for each service on stdout, sorted by the byte order of its Compose path `<name>/compose.yml`, with its state `enabled` or `disabled` padded to a fixed width, followed by the service id. A service of a disabled stack SHALL show as `disabled`.

#### Scenario: Mixed states

- **GIVEN** the services `redis` and `plex`, where `plex` is disabled
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout is:

  ```text
  disabled  plex
  enabled   redis
  ```

### Requirement: Enable and disable

`holo docker enable <service>` SHALL remove the service's `.disabled` file, and `holo docker disable <service>` SHALL create an empty one, without running `docker`. holo SHALL log the service's full id and that `holo docker up <stack>` applies the change. When the service already has the requested state, holo SHALL change nothing and log that.

#### Scenario: Disable a service

- **GIVEN** the registered stack `media` has `plex`
- **WHEN** the user runs `holo docker disable plex`
- **THEN** `plex/.disabled` exists, and holo logs that `media/plex` is disabled and that `holo docker up media` applies the change

#### Scenario: Already disabled

- **GIVEN** `plex` of `media` is disabled
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo changes nothing and logs that `media/plex` is already disabled

### Requirement: Service names on the command line

`enable`, `disable`, `configure`, `override`, `logs`, `restart`, and `exec` SHALL take `<name>` or `<stack>/<name>`, searching the named stack or all registered stacks. Without `--compose-service`, `logs`, `restart`, and `exec` SHALL also match a managed helper container by Compose service name when no folder matches. Invalid forms SHALL name both forms; unknown stacks list registered names; ambiguous names list full ids; missing names point to `holo docker ls` and unread stacks.

#### Scenario: Service in another stack

- **GIVEN** the stacks `base` and `media` are registered, and `media` has `plex`
- **WHEN** the user runs `holo docker disable plex` in any folder
- **THEN** holo disables `plex` in `media`

#### Scenario: Ambiguous name

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `base/web, media/web`

#### Scenario: Full id

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable media/web`
- **THEN** holo enables `web` in `media`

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

#### Scenario: Address with a group

- **WHEN** the user runs `holo docker enable media/app/plex`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and changes nothing

### Requirement: Image reference check

`holo docker new` SHALL check the image with a basic reference check of `[registry[:port]/]path[:tag][@algorithm:digest]`, such as `nginx:1.27`, `ghcr.io/owner/app:v1`, or `registry:5000/app@sha256:<digest>`. The check SHALL catch typos such as an empty tag, upper-case letters or leading/trailing separators in the path, or malformed algorithm/digest segments, not every invalid reference.

#### Scenario: Empty tag

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web --image nginx:`
- **THEN** holo fails with an error that `nginx:` is not an image reference, and creates nothing

#### Scenario: Malformed digest or trailing repository separator

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web --image nginx@sha256:nothex` or `holo docker new web --image nginx/`
- **THEN** holo fails with an error that the image reference is invalid, and creates nothing

### Requirement: Template content

The template that `--image` uses SHALL define one service of that name, with every value quoted. The service SHALL use the given image, the service name as `container_name`, `<name>.internal` as `hostname`, and `restart: unless-stopped`. It SHALL run as `${HOLO_UID}:${HOLO_GID}`, set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback, and bind-mount `${HOLO_DATA_DIR}/<name>` to `/config` in the long volume syntax.

#### Scenario: Data path with a colon

- **GIVEN** `data_dir` is `/srv/a:b`
- **WHEN** Compose reads the new service
- **THEN** the bind source stays `/srv/a:b/<name>`, because the long volume syntax has no `:` separator

#### Scenario: Internal hostname

- **GIVEN** one stack `apps` is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `whoami/compose.yml` sets `hostname: "whoami.internal"`
- **AND** another container in the same stack (or linked with `holo.networks`) reaches it as `whoami.internal`

### Requirement: Template guidance

The template SHALL stop Compose with the hint `run holo config set uid <uid>` or `run holo config set gid <gid>` while `uid` or `gid` is unset. Its comments SHALL say that holo adds its labels, its network, and missing bind-mount paths at deploy time, that the file is the user's to edit, and that changes for one host only belong in `compose.local.yml` next to it.

#### Scenario: Preferences not set yet

- **GIVEN** `uid` and `gid` are not set
- **WHEN** the user runs `holo docker config` after `holo docker new`
- **THEN** Compose fails with the hint `run holo config set uid <uid>`

#### Scenario: Pointer to the local override

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** the comments in `whoami/compose.yml` name `compose.local.yml` as the place for changes on one host
- **AND** holo creates no `compose.local.yml`

### Requirement: Ingress options for new services

`holo docker new` SHALL accept one of `--public <port>`, `--private <port>`, and `--direct <port>`, where the port is a number from 1 to 65535. With one of them, the template SHALL also hold the labels `holo.ingress` and `holo.port`, quoted, and a comment that points to `docs/routes.md` and to `compose.local.yml`. holo SHALL refuse two of these options together, and any of them without a port. Without them the template SHALL stay as it is.

#### Scenario: New public service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10 --public 80`
- **THEN** `whoami/compose.yml` holds `holo.ingress: "public"` and `holo.port: "80"` under the service's `labels`

#### Scenario: New direct service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new media --image plexinc/pms-docker:1.41.0 --direct 32400`
- **THEN** `media/compose.yml` holds `holo.ingress: "direct"` and `holo.port: "32400"` under the service's `labels`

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

`holo docker new [<stack>/]<name> --template <template>` SHALL create `<name>/compose.yml` from a built-in template (`dockflare`, `caddy` or `autoheal`), with the stack and name checks of `--image` but at most 50 characters, or from a template of a repository. An infra template goes to `infra`. holo SHALL need exactly one of `--image` and `--template`, and refuse `--template` with `--image` or a route option, and an unknown template. Each refusal SHALL create nothing.

#### Scenario: New service from a built-in template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo creates `dockflare/compose.yml` from the Dockflare template, in the stack `infra`
- **AND** `holo docker ls infra` shows `enabled   dockflare`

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

- **GIVEN** one stack is registered, and no repository in `template_repos` has `traefik`
- **WHEN** the user runs `holo docker new proxy --template traefik`
- **THEN** holo fails with an error that no template is called `traefik` and that points to `holo docker templates`, and creates nothing

#### Scenario: Malformed template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new proxy --template ../traefik`
- **THEN** holo fails with an error that says which two forms `--template` takes, sends no request, and creates nothing

#### Scenario: Template name too long for its helper names

- **WHEN** the user runs `holo docker new` with a name of 51 characters and `--template caddy`
- **THEN** holo fails with an error that the name needs 2 to 50 characters, because the template's helper names, such as `<name>-socket-proxy`, add a suffix to it, and creates nothing

### Requirement: Dockflare template services

The Dockflare template for the name `<name>` SHALL define four services: `<name>` (Dockflare), `<name>-redis`, `<name>-socket-proxy`, and `<name>-cloudflared`. Each SHALL use its service name as `container_name`, `restart: unless-stopped`, and an image pinned to a version tag, never `latest` or `stable`. Every value SHALL be quoted. The template SHALL define no named volumes.

#### Scenario: Services of a new Dockflare stack

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** `dockflare/compose.yml` defines the services `dockflare`, `dockflare-redis`, `dockflare-socket-proxy`, and `dockflare-cloudflared`
- **AND** no image in it ends in `:latest` or `:stable`
- **AND** it has no top-level `volumes` section

#### Scenario: Other name

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new tunnel --template dockflare`
- **THEN** `tunnel/compose.yml` defines the services `tunnel`, `tunnel-redis`, `tunnel-socket-proxy`, and `tunnel-cloudflared`

### Requirement: Dockflare service

The `<name>` service SHALL run Dockflare in external mode (`USE_EXTERNAL_CLOUDFLARED=true`), as `${HOLO_UID}:${HOLO_GID}`, without a `hostname` of its own, because Dockflare finds its own container by its hostname, and SHALL set `TZ` from `HOLO_TIMEZONE` with `UTC` as the fallback. It SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/app/data` in the long volume syntax, and SHALL reach Redis and the Docker API through the template's `<name>-redis` and `<name>-socket-proxy` services.

#### Scenario: Data path

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `dockflare`
- **THEN** holo creates `/srv/data/dockflare` if it is missing, and Dockflare keeps its encrypted configuration and its key there

#### Scenario: Backends

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the `dockflare` service sets `REDIS_URL` to `redis://dockflare-redis:6379/0` and `DOCKER_HOST` to `tcp://dockflare-socket-proxy:2375`

### Requirement: Dockflare web UI

The `<name>` service SHALL publish container port 5000 on host port 5000 at `127.0.0.1` only, in the long port syntax, whatever `lan_ip` is. The template SHALL add no `holo.ingress` label, so holo plans no tunnel route for the UI and never adds `<name>` to a tunnel network. cloudflared reaches the UI over `<name>_egress`. Its comments SHALL say how to reach the setup wizard through an SSH tunnel, that the UI route serves the UI after the wizard is done, and how to turn that route off.

#### Scenario: Host with a LAN address

- **GIVEN** `lan_ip` is `192.0.2.10`, and the host runs Docker Engine 28.0.0 or newer
- **WHEN** the Dockflare stack is up
- **THEN** the setup wizard is reachable at `http://127.0.0.1:5000` on the host, and not at `http://192.0.2.10:5000`

#### Scenario: Setup from another machine

- **GIVEN** the Dockflare stack is up on the host `server`
- **WHEN** the user runs `ssh -L 5000:127.0.0.1:5000 server` on their own machine
- **THEN** the wizard is reachable at `http://127.0.0.1:5000` on that machine

#### Scenario: No holo route for the UI

- **GIVEN** `public_domain` is `example.com`, and the UI route is turned on
- **WHEN** the user runs `holo docker config` for a stack with `dockflare`
- **THEN** `.compose.auto.ingress.yml` has no entry for `dockflare-cloudflared` or `dockflare`
- **AND** holo logs no route for `dockflare`

### Requirement: Dockflare UI route

The `<name>` service SHALL carry Dockflare's route labels with the route turned on and public: `dockflare.enable: "true"`, `dockflare.hostname: "<name>.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://<name>:5000"`, and `dockflare.access.groups: "public-default-bypass"`, whatever `dockflare_public_group` is. `holo docker new --template dockflare` SHALL fail, and create nothing, while `public_domain` is unset.

#### Scenario: New service

- **GIVEN** `public_domain` is `example.com`, and one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the `dockflare` service in `dockflare/compose.yml` has the label `dockflare.enable: "true"`
- **AND** it has the labels `dockflare.hostname: "dockflare.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Host without a public domain

- **GIVEN** `public_domain` is unset, and one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo fails with an error that names `holo config set public_domain`
- **AND** `dockflare` does not exist

#### Scenario: Route turned on

- **GIVEN** `public_domain` is `example.com`, and `dockflare_public_group` is `public-sso`
- **WHEN** the user runs `holo docker config` for a stack with `dockflare` and no `compose.local.yml`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Domain unset later

- **GIVEN** the stack has `dockflare`, `TUNNEL_TOKEN` and `TUNNEL_ID` are stored, and `public_domain` is unset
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

### Requirement: Dockflare template networks

The template SHALL declare two networks: `<name>_internal` with `internal: true`, and `<name>_egress`. `<name>-redis` and `<name>-socket-proxy` SHALL join only `<name>_internal`. `<name>` SHALL join both, so it reaches the Cloudflare API, and SHALL NOT join `default`, so services on stack or ingress networks cannot reach it. `<name>-cloudflared` SHALL join only `<name>_egress` in the template, so it reaches Cloudflare and `<name>:5000` without joining any stack's default network.

#### Scenario: Backends without internet access

- **WHEN** Compose resolves a stack with `dockflare`
- **THEN** `dockflare-redis` and `dockflare-socket-proxy` are only on `dockflare_internal`, which has no route outside the host
- **AND** `dockflare` is on `dockflare_internal` and `dockflare_egress`, and not on `holo_infra`

#### Scenario: Peer on the stack's network

- **GIVEN** the Dockflare stack is up, and another container is on a stack default network
- **WHEN** that container connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

#### Scenario: Cloudflared reaches the UI

- **GIVEN** `infra` has `dockflare`, and `apps` has an existing managed tunnel network `holo_tunnel_apps`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo attaches `dockflare-cloudflared` to `holo_tunnel_apps` with `docker network connect`, so it is on `holo_dockflare_egress` and `holo_tunnel_apps`, and not on `holo_infra`

#### Scenario: Peer on the tunnel network

- **GIVEN** the Dockflare stack is up, and a routed service in `apps`, not in host network mode, is on `holo_tunnel_apps`
- **WHEN** that service connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

### Requirement: Socket proxy allow-list

`<name>-socket-proxy` SHALL mount `/var/run/docker.sock` read-only, accept connections only from `<name>`, and refuse every request that its allow-list does not name. The allow-list SHALL hold only `GET` and `HEAD` for ping, version, events, the container list, and one container's inspect data. Every other method and path SHALL be refused, including container logs, archives, exports, and every `POST`.

#### Scenario: Write request

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` sends a request to create a container through the proxy
- **THEN** the proxy refuses it

#### Scenario: Read outside the allow-list

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` asks the proxy for another container's logs or for a file archive from it
- **THEN** the proxy refuses it

#### Scenario: Calls Dockflare needs

- **GIVEN** the Dockflare stack is up
- **WHEN** `dockflare` lists containers, inspects one, and watches events through the proxy
- **THEN** the proxy allows each request

### Requirement: Cloudflared in external mode

`<name>-cloudflared` SHALL run `tunnel --no-autoupdate run` and read the tunnel token from its `TUNNEL_TOKEN` environment variable, never from its command line. It SHALL carry the label `holo.ingress.controller: "tunnel"`.

#### Scenario: Token outside the command line

- **WHEN** the Dockflare stack is up
- **THEN** `docker ps --no-trunc` shows no tunnel token in the command of `dockflare-cloudflared`

#### Scenario: Controller label

- **WHEN** the Dockflare stack is up
- **THEN** `docker ps --filter label=holo.ingress.controller=tunnel` lists `dockflare-cloudflared`

### Requirement: Required tunnel variables

The template SHALL take the tunnel token from the variable `TUNNEL_TOKEN` and the tunnel ID from `TUNNEL_ID`, and SHALL stop Compose with the hint `run holo env set TUNNEL_TOKEN` or `run holo env set TUNNEL_ID` while one is unset or empty. Every command that loads the stack's Compose project, including `holo docker down`, SHALL fail with that hint until both are set.

#### Scenario: Variables not stored yet

- **GIVEN** `dockflare` was created from the template and neither variable is stored
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo env set TUNNEL_TOKEN` or `run holo env set TUNNEL_ID`

#### Scenario: Variables stored

- **GIVEN** the user ran `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`
- **WHEN** the user runs `holo docker config`
- **THEN** the configuration is valid, and holo prints neither value

#### Scenario: Teardown after a variable was removed

- **GIVEN** the Dockflare stack is up, and the user ran `holo env unset TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker down`
- **THEN** Compose fails with the hint `run holo env set TUNNEL_TOKEN` and stops nothing
- **AND** after the user stores any value with `holo env set TUNNEL_TOKEN`, `holo docker down` stops the stack

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set`, make `${HOLO_DATA_DIR}/<name>` writable, run `holo docker up infra`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, then use the UI at `https://<name>.<public_domain>`, and optionally turn the UI route off with `holo docker override <name> --label dockflare.enable=false`. The lines SHALL name no secret.

#### Scenario: Created from the template

- **GIVEN** `public_domain` is `example.com`, and `media` is the only registered stack
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo docker up infra`, and `https://dockflare.example.com`
- **AND** an `info` line names `holo docker override dockflare --label dockflare.enable=false`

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

A file from a built-in template SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`, then an LF. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that LF. The next line SHALL say that holo manages the file, that its header decides how holo renders it, and that changes belong in `compose.local.yml`. Line 3 adds `# holo-answers:` for questions. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the first line of `dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: Header and answers of a new Caddy service

- **GIVEN** one stack is registered
- **WHEN** a script runs `holo docker new caddy --template caddy` without a terminal
- **THEN** the first line of `caddy/compose.yml` is `# holo-template: template=caddy version=9 service=caddy sha256=<hex>`
- **AND** the third line is `# holo-answers: {"http3":false}`, and `<hex>` matches every byte after the first LF

#### Scenario: No header for an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `whoami/compose.yml` does not start with `# holo-template:`

### Requirement: Recognizing managed files

holo SHALL treat a file as managed only when its first line, of at most 512 bytes up to an LF and with an optional CR before it, starts with `# holo-template:`. Unless its first field is `repo=`, that line SHALL hold exactly the four fields, in order: a template of 1 to 32 lowercase letters, digits and `-`, a decimal version, a service name that is a lowercase DNS label, and 64 lowercase hex digits. Any other line with the marker is malformed.

#### Scenario: Marker after the first line

- **GIVEN** a `compose.yml` whose second line starts with `# holo-template:`
- **THEN** holo treats the file as not managed

#### Scenario: Invalid service name

- **GIVEN** a managed file whose header holds `service=a$b`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that file with a fixed message that doesn't repeat `a$b`, and leaves it unchanged

### Requirement: Edit a local override in an editor

`holo docker override <service>` without edit flags SHALL open the service's `compose.local.yml` in the editor that `VISUAL` names, else `EDITOR`, else `vi`, skipping empty or whitespace-only variables. holo SHALL run the variable's value as shell text through `sh`, with the file's path as its argument, so it may hold options. holo SHALL wait for the editor to exit.

#### Scenario: Editor from the environment

- **GIVEN** `VISUAL` is unset and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo runs `nano -w` with the path of `web/compose.local.yml`, and waits for it

#### Scenario: Directory in place of the file

- **GIVEN** `web/compose.local.yml` is a directory
- **WHEN** the user runs `holo docker override web`
- **THEN** holo fails with an error that names the path, and opens no editor

#### Scenario: Whitespace-only VISUAL falls back to EDITOR

- **GIVEN** `VISUAL` is `"   "` and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo ignores `VISUAL` and launches `nano -w`

### Requirement: Skeleton of a new local override

When `compose.local.yml` is missing, the editor form SHALL first create it with comments that explain the file, a `services:` key, and the service's name as a key under it, so the file is valid Compose as created. holo SHALL remove that skeleton after the editor exits only when it is still the same file with the same bytes. holo SHALL then log that it made no change.

#### Scenario: New override

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web`, adds a label in the editor and saves
- **THEN** `web/compose.local.yml` holds the skeleton and the new label

#### Scenario: Editor closed without changes

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web` and quits the editor without saving
- **THEN** holo removes `web/compose.local.yml`, logs that nothing changed, runs no `docker` command, and exits with code 0

### Requirement: Check after an editor session

After the editor exits with code 0, holo SHALL look at the path again. New bytes, in a regular file or a link to one, SHALL be validated as `holo docker config` does, and a removed file SHALL be validated as a stack without the override. Unchanged bytes need no check. Another file type, or a link to a missing file, SHALL be an error without validation. When validation fails, holo SHALL keep the file, fail, and say to run `holo docker override <stack>/<name>` again.

#### Scenario: Invalid edit

- **GIVEN** the user saves a `compose.local.yml` that Compose rejects
- **WHEN** the editor exits
- **THEN** holo keeps the file, prints Compose's error, says to run `holo docker override <stack>/web` again, and exits with a non-zero code

#### Scenario: Valid edit

- **WHEN** the user saves a valid change and the editor exits
- **THEN** holo logs `configuration is valid` and says to run `holo docker up <stack>` to apply it

#### Scenario: Editor saves through a rename

- **GIVEN** `web/compose.local.yml` exists
- **WHEN** the editor saves by writing a new file and renaming it over the old one
- **THEN** holo reads the new file and validates the stack

#### Scenario: Editor retargets a linked directory

- **GIVEN** `web` is a link to a directory without `compose.local.yml`
- **WHEN** the editor points the link at another directory, whose `compose.local.yml` Compose rejects
- **THEN** holo removes the skeleton it created in the first directory, validates the file the path now leads to, and fails

#### Scenario: Link to a missing file

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the editor replaces the skeleton with a link to a missing file
- **THEN** holo fails with an error that the path is a link to a missing file, and runs no `docker` command

### Requirement: Editor that fails

When the editor, or the shell that starts it, exits with a non-zero code, holo SHALL keep any edit, remove an unchanged skeleton that this command created, skip validation, and fail with an error that names the editor variable it used, but not its value.

#### Scenario: Editor fails

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the editor exits with code 1 without saving
- **THEN** holo removes the skeleton, runs no `docker` command, and fails with an error that the editor from `EDITOR` failed

### Requirement: Set and remove labels and variables

`--label KEY=VALUE` and `--env KEY=VALUE` SHALL set a label or an environment variable under the service in `compose.local.yml`, creating the file when it is missing. `--unset-label KEY` and `--unset-env KEY` SHALL remove that entry. Each flag MAY repeat. With any of them, holo SHALL open no editor. The flags SHALL write under the Compose service whose name is the service directory's name, unless `--compose-service` names another.

#### Scenario: First label

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label holo.ingress=private`
- **THEN** `web/compose.local.yml` sets the label `holo.ingress` to `private` for the service `web`
- **AND** `holo docker config` includes it after `web/compose.yml`

#### Scenario: Override value wins

- **GIVEN** `web/compose.yml` sets the label `dockflare.enable` to `false`
- **WHEN** the user runs `holo docker override web --label dockflare.enable=true`
- **THEN** the deployed service has the label `dockflare.enable` set to `true`

#### Scenario: Several flags

- **WHEN** the user runs `holo docker override web --label a=1 --env TZ=UTC --unset-label b`
- **THEN** holo sets the label `a` and the variable `TZ`, removes the label `b`, and writes the file once

### Requirement: Scope of an unset

`--unset-label` and `--unset-env` SHALL remove only the entry in `compose.local.yml`. A label or variable that the service's `compose.yml` sets SHALL stay. When the key is not in `compose.local.yml`, holo SHALL log that it is not set there and change nothing for it. When a removal leaves `labels` or `environment` empty, holo SHALL remove that key too, then the service when nothing is left under it, then `services` when nothing is left under it.

#### Scenario: Key from compose.yml

- **GIVEN** `web/compose.yml` sets the label `holo.ingress` and `compose.local.yml` does not
- **WHEN** the user runs `holo docker override web --unset-label holo.ingress`
- **THEN** holo logs that `holo.ingress` is not set in `compose.local.yml`, writes no file, and exits with code 0
- **AND** the deployed service keeps the label from `compose.yml`

#### Scenario: Last label removed

- **GIVEN** `compose.local.yml` sets the label `a` under `labels`, and the variable `TZ` under `environment`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** the file no longer holds the `labels` key, and still holds the service `web` with its `environment`

#### Scenario: Last entry of a helper service

- **GIVEN** `dockflare/compose.local.yml` sets a label of `dockflare` and only the label `autoheal` of `dockflare-redis`
- **WHEN** the user runs `holo docker override dockflare --compose-service dockflare-redis --unset-label autoheal`
- **THEN** the file no longer names `dockflare-redis`, and keeps the label of `dockflare`

#### Scenario: A comment keeps the service

- **GIVEN** `compose.local.yml` holds a comment under the service `web`, and only the label `a`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** the file keeps the service `web` and its comment

### Requirement: Keys and values of an override

A label key SHALL start with a letter or digit and hold only letters, digits, `.`, `-`, `_`, and `/`. A variable name SHALL match `[A-Za-z_][A-Za-z0-9_]*`. A key given twice SHALL be an error. holo SHALL write each key and value as a double-quoted YAML string with the exact text given, so Compose still interpolates `${NAME}`. On any of these errors holo SHALL write no file.

#### Scenario: Invalid variable name

- **WHEN** the user runs `holo docker override web --env 1TZ=UTC`
- **THEN** holo fails with an error that names `1TZ`, and writes no file

#### Scenario: Argument without a key

- **WHEN** the user runs `holo docker override web --env example-value`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, stderr holds no `example-value`, and holo writes no file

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

### Requirement: Keep the rest of an override file

An edit flag SHALL change only the lines of the entries it sets or removes, and the `labels:` or `environment:` line it adds or removes. Every other line SHALL stay byte for byte, comments included, and a comment after a replaced value SHALL stay. A new line SHALL use the file's line end, and SHALL go after the last line of its block, including a deeper line that looks like a comment. Block-scalar bodies, flow punctuation, and `#` comments containing `:` SHALL NOT confuse key scanning.

#### Scenario: Comments survive

- **GIVEN** `compose.local.yml` holds comments and the label `a`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the file holds the same comments, the label `a` on its own line as before, and the label `b` after it

#### Scenario: Comment on a replaced entry

- **GIVEN** `compose.local.yml` holds the line `      a: "1" # why`
- **WHEN** the user runs `holo docker override web --label a=2`
- **THEN** that line becomes `      "a": "2" # why`

#### Scenario: Block scalar with a line like a comment

- **GIVEN** the service `web` ends with `command: |`, whose last line is `      # still the command`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

#### Scenario: Block scalar body containing a YAML anchor or tag token

- **GIVEN** `compose.local.yml` has a service `web` with a literal block scalar `command: |` containing `&foo` or `!bar` in its body
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo treats the scalar body as literal text, adds the label cleanly, and preserves the scalar unchanged

#### Scenario: Comment with colon after a plain key

- **GIVEN** `compose.local.yml` contains an entry `      KEY # note: keep` or a flow collection `[a, b]` inside the service
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo does not treat `: keep` inside the comment as a mapping colon or fail on valid flow punctuation

#### Scenario: CRLF line ends

- **GIVEN** `compose.local.yml` ends its lines with CRLF
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the new line ends with CRLF too

#### Scenario: Block scalar that ends with a line of spaces

- **GIVEN** the service `web` ends with `command: |`, whose last line holds only spaces, more than the command's other lines
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a file it cannot edit line by line, and write nothing. It edits only a block map of one-line entries under `labels` or `environment`, without links, tabs in indentation, document markers, a byte order mark, an indented top level, multi-line quotes, `|+` or `>+` scalars, merge keys, anchors, aliases, tags, or escapes it can't read around the service. The error SHALL name the file, a line number, and the reason, never the line's text, and SHALL point to the editor form.

#### Scenario: Labels as a list

- **GIVEN** `compose.local.yml` lists the labels of `web` as `- a=1`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and says to run `holo docker override <stack>/web`, and the file is unchanged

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

- **GIVEN** `web/compose.local.yml`, or the directory `web`, is a symbolic link
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the link and says to use `holo docker override <stack>/web`, and writes nothing

#### Scenario: Several documents

- **GIVEN** `compose.local.yml` holds a `---` line
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar that keeps its trailing lines

- **GIVEN** another service in `compose.local.yml` holds `command: |+`, or `TEXT: !!str |+` under its `environment`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar without a line end at the end of the file

- **GIVEN** `compose.local.yml` ends with `TOKEN: |` and the indented line `demo`, with no line end after it
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the last line, never shows `demo`, and the file is unchanged

#### Scenario: Comment left under a block scalar

- **GIVEN** the service `web` holds `command: |-`, then `labels:` with a comment deeper than `command` and the one label `a`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails with an error that names the file and the comment's line, never shows the comment, and the file is unchanged

#### Scenario: Quoted value over several lines

- **GIVEN** `compose.local.yml` holds `TEXT: 'first` under `environment`, and the quote closes on the next line, `    #second'`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo fails with an error that names the file and the line of `TEXT`, never shows the value, and the file is unchanged

#### Scenario: Byte order mark or indented top level

- **GIVEN** `compose.local.yml` starts with a UTF-8 byte order mark, or its `services:` key is indented, and it sets the label `a` for `web`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar after a block scalar in a list item

- **GIVEN** another service in `compose.local.yml` holds a list item `- command: |-`, then the item's `environment` with `TOKEN: |` and the indented line `demo` at the end of the file, with no line end after it
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the last line, never shows `demo`, and the file is unchanged

#### Scenario: Block scalar header on its own line

- **GIVEN** another service in `compose.local.yml` holds `TOKEN:`, then `|` alone on the next line, then the line `demo` at the column of the `|`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the line of the `|`, never shows `demo`, and the file is unchanged

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. holo SHALL log edit completion (`✓ set` / `✓ removed`) only after save and validation succeed. When validation fails, holo SHALL restore the file it changed, or remove the file it created, while the file is still what holo wrote. Then it SHALL validate the stack again in the same way, so the generated `.compose.auto*.yml` match the file as it is, and fail.

#### Scenario: The change breaks the stack

- **GIVEN** `web` has no `compose.local.yml`, and Compose rejects the stack only with the new label
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `web/compose.local.yml`, does not print `✓ set`, logs that it checks the stack again without the change, and fails with an error that the change makes the stack's configuration invalid
- **AND** the generated files are the ones `holo docker config` writes for the stack without the change

#### Scenario: Validation fails with tunnel routes

- **GIVEN** the stack has tunnel routes, and only the check of the edit fails
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and `.compose.auto.ingress.yml` again holds the stack's routes

#### Scenario: The stack fails without the change too

- **GIVEN** Compose rejects the stack with or without the change
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and fails with an error that the stack's configuration is invalid also without the change, which says to run `holo docker config <stack>` to see why
- **AND** the generated files are the ones that a failed `holo docker config` leaves, so `.compose.auto.ingress.yml` may be missing

### Requirement: Edit that changes nothing

When the edit flags leave the file's bytes as they are, holo SHALL log that nothing changed, write no file, and run no `docker` command. An entry counts as set only when its value is a quoted string with the same text. A plain or empty value SHALL be rewritten as a quoted string, because Compose may read it as another type.

#### Scenario: Value already set

- **GIVEN** `compose.local.yml` already sets the label `a` to `"1"`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo logs that nothing changed, writes no file, and runs no `docker` command

#### Scenario: Plain value

- **GIVEN** `compose.local.yml` sets the variable `A` to the plain value `001`, which Compose reads as the number 1
- **WHEN** the user runs `holo docker override web --env A=001`
- **THEN** holo writes `"A": "001"` and validates the stack

### Requirement: Rollback that cannot finish

When the file changed again after holo wrote it, holo SHALL leave it alone, still validate the stack again, and fail with an error that it could not restore the file, which says to run `holo docker config <stack>` once it is fixed.

#### Scenario: File changed during validation

- **GIVEN** another program rewrites `compose.local.yml` while holo validates the stack, and validation fails
- **WHEN** holo rolls back
- **THEN** holo keeps the other program's file, and fails with an error that names `compose.local.yml`

### Requirement: Hints that name the service

Every hint of `override` SHALL name the service by its full id `<stack>/<name>`, so the user can copy the command. When only the change breaks the stack, the hint SHALL also name the Compose service the flags wrote under, and say to give the right name with `--compose-service` or to use the editor form.

#### Scenario: Different Compose service name

- **GIVEN** `media/compose.yml` of the stack `home` defines the Compose service `plex`, and no service `media`
- **WHEN** the user runs `holo docker override media --label a=1`
- **THEN** validation fails, holo removes the file it created, and its error names the Compose service `media`, `--compose-service`, and `holo docker override home/media`

### Requirement: Override file writes

holo SHALL write `compose.local.yml`, the editor's skeleton included, as a whole, so a reader never sees a partly written file, and SHALL refuse contents larger than 1 MiB. A file holo creates SHALL never replace a file that appeared meanwhile. When holo creates an override from scratch, it SHALL apply the user's umask. When holo rewrites an existing file or restores a file it deleted, it SHALL keep its owner, group, mode, and access ACL. A save that holo displaces SHALL be kept.

#### Scenario: Private file

- **GIVEN** `compose.local.yml` has mode `0600`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the file still has mode `0600`

#### Scenario: Rollback of a deleted private file

- **GIVEN** `compose.local.yml` has mode `0600` and contains only the label `a`
- **WHEN** the user runs `holo docker override web --unset-label a` and validation fails
- **THEN** holo restores the file with its original contents and mode `0600`

### Requirement: Override values stay out of logs

holo SHALL never log, print, or put in an error the value of a label or variable given to `override`, at any log level. Its log lines SHALL name the key and the service id, such as `set label holo.ingress of web`. holo SHALL never print the file's contents or `docker compose config` output. Compose's own error messages SHALL pass through on stderr, as `holo docker config` passes them, with the same values hidden.

#### Scenario: Verbose run

- **WHEN** the user runs `holo -vv docker override web --env API_KEY=example-value`
- **THEN** stderr names `API_KEY` and holds no `example-value`

#### Scenario: Value with a broken interpolation

- **WHEN** the user runs `holo docker override web --env 'API_KEY=example-value-${'`
- **THEN** holo fails with Compose's `invalid interpolation format for` line, restores the file, and stderr holds no `example-value`

### Requirement: Disabled service override

holo SHALL allow an override of a disabled service. Because Compose then does not load the file, holo SHALL warn that the override is checked only once the service is enabled, and SHALL still validate the stack.

#### Scenario: Disabled service

- **GIVEN** `web` is disabled
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo writes the file, warns that `web` is disabled and its override is checked once it is enabled, and validates the stack

### Requirement: Caddy template services

The Caddy template for `<name>` SHALL define `<name>` (caddy-docker-proxy) and `<name>-socket-proxy`, each with its service name as `container_name`, `restart: unless-stopped`, and a version-pinned image, with every value quoted and no named volumes. It SHALL define two networks: `<name>_internal` (`internal: true`) and `<name>_egress` (normal bridge for outbound Let's Encrypt traffic).

#### Scenario: Services of a new Caddy service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `caddy/compose.yml` defines `caddy` and `caddy-socket-proxy`, the networks `caddy_internal` (`internal: true`) and `caddy_egress`, and no top-level `volumes` section
- **AND** no image in it ends in `:latest` or `:stable`

### Requirement: Caddy service

The `<name>` service SHALL run as `${HOLO_UID}:${HOLO_GID}` with a read-only root filesystem, no capabilities, `no-new-privileges`, and the sysctl `net.ipv4.ip_unprivileged_port_start` set to `0`. It SHALL publish `80/tcp` and `443/tcp` (plus `443/udp` when `http3` is `true`), and SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/data`, with `XDG_CONFIG_HOME` set to `/data/config`, so that Caddy keeps all its state in that one folder.

#### Scenario: Data paths

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `caddy`
- **THEN** holo creates `/srv/data/caddy` if it is missing, and Caddy keeps its certificates under `/srv/data/caddy/caddy` and its saved configuration under `/srv/data/caddy/config`

### Requirement: Caddy container TCP sysctls

The `<name>` service SHALL also set the per-namespace TCP sysctls `net.ipv4.tcp_slow_start_after_idle` to `0`, `net.ipv4.tcp_mtu_probing` to `1`, and `net.ipv4.tcp_notsent_lowat` to `131072` under `sysctls`, whether `http3` is `false` or `true`.

#### Scenario: Container sysctls

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy` (with `http3` off or `--set http3=true`)
- **THEN** the `caddy` service in `caddy/compose.yml` sets `net.ipv4.ip_unprivileged_port_start: "0"`, `net.ipv4.tcp_slow_start_after_idle: "0"`, `net.ipv4.tcp_mtu_probing: "1"`, and `net.ipv4.tcp_notsent_lowat: "131072"` under `sysctls`

### Requirement: Caddy service wiring

The `<name>` service SHALL set `CADDY_DOCKER_LABEL_PREFIX` to `holo.caddy`, `CADDY_INGRESS_NETWORKS` to `${HOLO_DIRECT_NETWORK}`, and `DOCKER_HOST` to `tcp://<name>-socket-proxy:2375`, carry the label `holo.ingress.controller: "direct"`, and declare the networks `<name>_internal` and `<name>_egress`.

#### Scenario: Networks after holo wires it

- **GIVEN** `caddy` was created from the template in `infra`, and registered stack `media` has the managed direct network `holo_direct_media`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo attaches `caddy` to `holo_direct_media` with `docker network connect`, so it is on `holo_caddy_internal`, `holo_caddy_egress`, and `holo_direct_media`, and not on `holo_infra` or `holo_media`

#### Scenario: Labels for another Caddy

- **GIVEN** the Caddy service is up, and another container has the labels `caddy: other.example.org` and `caddy.reverse_proxy: 192.0.2.20:80`
- **WHEN** Caddy reads the containers' labels
- **THEN** it serves no site for `other.example.org`

### Requirement: Caddy admin API and secrets

The `<name>` service SHALL set `CADDY_ADMIN` to `off`, so that Caddy's admin API is off unless a `holo.caddy` label sets Caddy's `admin` option. Its environment SHALL hold no secret, because labels from any container or image on the host can read it through Caddy's templates.

#### Scenario: Admin API off

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** the `caddy` service in `caddy/compose.yml` sets `CADDY_ADMIN: "off"` and no token, password, or key

### Requirement: Caddy socket proxy

`<name>-socket-proxy` SHALL run as `65534:${HOLO_DOCKER_GID}` without root, mount `/var/run/docker.sock` read-only, listen on all addresses of `<name>_internal` and publish no port, accept connections only from `<name>`, and be only on that network. Its allow-list SHALL hold only `GET` for ping, info, events, the container list, and the network list, and `HEAD` for ping. Every other method and path SHALL be refused, including container and network inspect, logs, archives, and every `POST`.

#### Scenario: Calls Caddy needs

- **GIVEN** the Caddy service is up
- **WHEN** `caddy` pings Docker, reads its info, lists containers and networks, and watches events through the proxy
- **THEN** the proxy allows each request

#### Scenario: Write request

- **GIVEN** the Caddy service is up
- **WHEN** `caddy` sends a request to create a container through the proxy
- **THEN** the proxy refuses it

### Requirement: Caddy socket proxy hardening

`<name>-socket-proxy` SHALL have a read-only root filesystem, drop every capability, and set `no-new-privileges`.

#### Scenario: Hardened proxy

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `caddy-socket-proxy` in `caddy/compose.yml` has `read_only: true`, `cap_drop: ["ALL"]`, and `security_opt: ["no-new-privileges:true"]`

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80 and 443 (plus UDP 443 if `http3` is `true`), create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, set `public_ip` and give the token `Zone: Zone: Read` and `Zone: DNS: Edit` so that `up` creates the DNS records, or else create DNS-only records by hand, run `holo docker up infra`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **GIVEN** `media` is the only registered stack
- **WHEN** a script runs `holo docker new caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, `install -d -o`, `public_ip`, `Zone: Zone: Read`, `Zone: DNS: Edit`, a DNS-only record, `holo docker up infra`, `holo docker new <stack>/<name>`, and `holo.ingress: direct`
- **AND** stderr does not ask the user to allow UDP 443

### Requirement: Autoheal template services

The `autoheal` template SHALL define the services `<name>`, which runs autoheal, and `<name>-socket-proxy`, both with `restart: unless-stopped` and on an internal network `<name>_internal` with no route outside the host. Neither SHALL publish a port.

#### Scenario: New autoheal service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** `autoheal/compose.yml` defines `autoheal` and `autoheal-socket-proxy` on the internal network `autoheal_internal`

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

After `holo docker new` with the `autoheal` template, holo SHALL log the next steps as a note and its details: set `holo config set autoheal_label autoheal`; run `holo docker up`, which recreates the containers of every stack with the label; opt a service out with `holo docker override <service> --label autoheal=false`, and a helper service by adding `--compose-service <name>`; and note that autoheal restarts only containers with a healthcheck.

#### Scenario: Next steps

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** stderr shows `· next steps for autoheal:` and the numbered steps below it, which name `holo config set autoheal_label autoheal` and the healthcheck

### Requirement: Compose service of an override

`holo docker override <service> --compose-service <name>` SHALL make the edit flags write under the Compose service `<name>` in the service directory's `compose.local.yml`, and the log lines SHALL name it. Before it selects a stack, holo SHALL refuse the option without an edit flag, and a name outside `[a-zA-Z0-9][a-zA-Z0-9_.-]*`. A name that the stack does not define SHALL fail the check after the edit, so holo restores the file.

#### Scenario: Helper service opts out

- **GIVEN** `dockflare/compose.yml` defines `dockflare` and `dockflare-redis`, and `compose.local.yml` sets a label of `dockflare`
- **WHEN** the user runs `holo docker override dockflare --compose-service dockflare-redis --label autoheal=false`
- **THEN** `dockflare/compose.local.yml` sets the label `autoheal` to `false` for `dockflare-redis` and keeps the label of `dockflare`
- **AND** stderr shows `set label autoheal of dockflare-redis in dockflare`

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

### Requirement: Override file left empty

When an unset leaves nothing but blank lines in `compose.local.yml`, holo SHALL delete the file, log `removed <path>: nothing was left in it`, and still log the hint to run `holo docker up <stack>`. When the check after the edit fails, holo SHALL create the file again with its old contents, unless another file appeared at its path meanwhile.

#### Scenario: Override removed in full

- **GIVEN** `web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label a=1`, then `holo docker override web --unset-label a`
- **THEN** `web/compose.local.yml` no longer exists, and holo logs that it removed it and that `holo docker up <stack>` applies the change

#### Scenario: Check fails after the delete

- **GIVEN** `compose.local.yml` sets only the label `a` of `web`, and the stack's check fails without the file
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails, and `compose.local.yml` exists again with its old contents

### Requirement: Healthchecks of the Dockflare template

The Dockflare template SHALL give each service a healthcheck that runs in the service's own image: `<name>` fetches `http://127.0.0.1:5000/ping` with `wget`, `<name>-redis` expects `PONG` from `redis-cli ping`, and `<name>-cloudflared` runs `cloudflared tunnel --metrics 127.0.0.1:20241 ready`, which needs a connection to Cloudflare's edge. cloudflared SHALL run with `--metrics 127.0.0.1:20241`.

#### Scenario: Dockflare stack is healthy

- **GIVEN** a stack with a service from the Dockflare template, deployed with its tunnel connected
- **WHEN** the start period has passed
- **THEN** `docker ps` shows `<name>`, `<name>-redis`, `<name>-cloudflared` and `<name>-socket-proxy` as `healthy`

### Requirement: Healthchecks of the socket proxies

Each socket proxy of the built-in templates SHALL run with `-allowhealthcheck`, and SHALL have the healthcheck `/healthcheck`, the image's own binary, which passes only while the proxy can open the Docker socket. Its health endpoint SHALL listen on `127.0.0.1:55555` inside the container only, and its allow-list SHALL stay as it was.

#### Scenario: Proxy without the socket

- **GIVEN** a socket proxy of a template that cannot open the Docker socket
- **WHEN** its healthcheck runs
- **THEN** the check fails, and the proxy becomes `unhealthy` after 5 failures

### Requirement: Healthcheck timing

Every healthcheck of the built-in templates SHALL run every 30 seconds with a 10-second timeout, and SHALL not count failures in the first 60 seconds after a start. The healthcheck of `<name>-cloudflared` SHALL mark the service `unhealthy` only after 10 failures in a row. Every other healthcheck SHALL do so after 5 failures in a row.

#### Scenario: Slow start

- **GIVEN** a template service whose check fails for its first 50 seconds
- **WHEN** it then passes
- **THEN** the service never becomes `unhealthy`

#### Scenario: Short tunnel outage

- **GIVEN** `<name>-cloudflared` is running and healthy
- **WHEN** the tunnel has no connection to Cloudflare for 2 minutes, then reconnects
- **THEN** the service never becomes `unhealthy`, and autoheal does not restart it

### Requirement: Caddy without a healthcheck

The Caddy service of the Caddy template SHALL have no healthcheck, because its image holds no program that can ask Caddy whether it serves while its admin API is off. Its socket proxy SHALL have one.

#### Scenario: Caddy template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** `caddy/compose.yml` gives `caddy-socket-proxy` a healthcheck, and `caddy` none

### Requirement: Create a service from an image

`holo docker new [<stack>/]<name> --image <image>` SHALL create `<name>/compose.yml` in that registered stack from holo's template, and log its path. Without `<stack>/`, holo SHALL use the only registered stack other than `infra`, and fail otherwise with the stacks to choose from. The name SHALL be a lowercase DNS label of 2 to 55 characters but not `core` or `app`. holo SHALL refuse a name that a directory of that stack, or a service of another stack, already has, and never overwrite a file.

#### Scenario: New app service

- **GIVEN** the only registered stack is `media`
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `whoami/compose.yml` in `media` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   whoami`

#### Scenario: Stack named in the address

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Several stacks and none named

- **GIVEN** the stacks `base`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo docker new <stack>/plex` and the stacks `base, media`, and creates nothing

#### Scenario: Infra left out

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Only infra registered

- **GIVEN** `infra` is the only registered stack
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo stack new <name>` and `holo docker new infra/plex`, and creates nothing

#### Scenario: App in infra by name

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/tool --image example/tool`
- **THEN** holo creates `tool/compose.yml` in `infra`

#### Scenario: Core service

- **WHEN** the user runs `holo docker new media/db --core --image postgres:17`
- **THEN** holo fails with a usage error that `--core` is not an option, and creates nothing

#### Scenario: Group in the address

- **WHEN** the user runs `holo docker new media/app/db --image postgres:17`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and creates nothing

#### Scenario: Name used in the same stack

- **GIVEN** the folder `web` exists in `media`, with or without its `compose.yml`
- **WHEN** the user runs `holo docker new media/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists, and creates nothing

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `web`
- **WHEN** the user runs `holo docker new base/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists in the stack `media` and that service names must be unique across registered stacks, and creates nothing

#### Scenario: Name that is not a hostname label

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

#### Scenario: Name of one character

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new x --image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, and creates nothing

#### Scenario: Name too long for its hostname

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new` with a name of 56 characters and `--image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, because Docker refuses the hostname `<name>.internal` over 64 bytes, and creates nothing

#### Scenario: Name of an old group folder

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new app --image nginx:1.27`, or uses the name `core`
- **THEN** holo fails with an error that the name is reserved because older holo versions used these folders, and creates nothing

#### Scenario: Name of a template's helper service

- **GIVEN** `infra` holds the service `autoheal` from the `autoheal` template, enabled or disabled
- **WHEN** the user runs `holo docker new infra/autoheal-socket-proxy --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service defines a Compose service of that name, and creates nothing

#### Scenario: Template whose helper name is in use

- **GIVEN** `infra` holds the service `caddy-socket-proxy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo fails with an error that the `caddy` template defines the Compose service `caddy-socket-proxy`, which the stack already uses, and creates nothing

#### Scenario: Renamed folder of a template service

- **GIVEN** `infra` holds the folder `watchdog`, whose `compose.yml` the `autoheal` template made for the service `watch`
- **WHEN** the user runs `holo docker new infra/watch-socket-proxy --image redis:7`, or `holo docker new infra/watch --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service `watchdog` defines a Compose service of that name, and creates nothing

#### Scenario: Empty mount point

- **GIVEN** the registered stack `media` is an empty folder, as an unmounted filesystem leaves it
- **WHEN** the user runs `holo docker new media/redis --image redis:7`
- **THEN** holo fails with an error that `media` is not a stack, which says to mount it or run `holo stack rm media`, and creates nothing

### Requirement: Fixed names of template networks

Every network that a built-in template declares SHALL have the Docker name `holo_` followed by its key, such as `holo_dockflare_internal` for `dockflare_internal` and `holo_caddy_egress` for `caddy_egress`, whatever the stack's folder or Compose project is called. The keys SHALL stay `<name>_internal` and `<name>_egress`, so overrides keep working.

#### Scenario: Dockflare in the infra stack

- **GIVEN** the stack folder `infra` with `dockflare`, `caddy`, and `autoheal` from their templates
- **WHEN** the user runs `holo docker up infra`
- **THEN** Docker has `holo_dockflare_internal`, `holo_dockflare_egress`, `holo_caddy_internal`, `holo_caddy_egress`, and `holo_autoheal_internal`, and none named `infra_*`

#### Scenario: A service in another stack is routed

- **GIVEN** the infra stack runs Dockflare, and stack `media` has `plex` with a public route
- **WHEN** the user runs `holo docker up media`
- **THEN** `plex` joins `holo_media` and `holo_tunnel_media`, and no network of Dockflare's template

### Requirement: Infra templates

`dockflare`, `caddy` and `autoheal` SHALL be infra templates: each runs once per host and serves every stack. `holo docker new [infra/]<name> --template <infra template>` SHALL create the service in the registered stack `infra`. holo SHALL refuse another stack in the address, with a hint to leave it out. It SHALL refuse the template while a service of any registered stack, enabled or disabled, comes from it, and name that service. Each refusal SHALL create nothing.

#### Scenario: Infra template without a stack

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `caddy/compose.yml` in `infra`

#### Scenario: Infra named in the address

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/caddy --template caddy`
- **THEN** holo creates `caddy/compose.yml` in `infra`

#### Scenario: Another stack in the address

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new media/caddy --template caddy`
- **THEN** holo fails with an error that names the infra stack and `holo docker new caddy --template caddy`, and creates nothing

#### Scenario: Second service from a template

- **GIVEN** the registered stack `base` has the service `dockflare` from the `dockflare` template, enabled or disabled
- **WHEN** the user runs `holo docker new tunnel --template dockflare`
- **THEN** holo fails with an error that names `base/dockflare`, and creates nothing

#### Scenario: Other templates stay free

- **GIVEN** the registered stack `infra` has `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `caddy/compose.yml` in `infra`

#### Scenario: Unreadable template header

- **GIVEN** the registered stack `media` has `web/compose.yml`, whose first line starts with `# holo-template:` but cannot be parsed
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo skips `web` in the check, and creates `caddy/compose.yml` in `infra`

### Requirement: Infra stack made on demand

When `infra` is not registered, `holo docker new` with an infra template SHALL create `<stacks_dir>/infra` as `holo stack new infra` does, and register it, only after every other check passed, and log that. When that folder exists, holo SHALL fail with a hint to run `holo stack add infra`. The other errors of `holo stack new` SHALL apply. If writing the service fails after that, `infra` SHALL stay registered and empty. A registered `infra` SHALL be used wherever its folder is.

#### Scenario: First infra template

- **GIVEN** `stacks_dir` is `/home/user/holo`, and only `media` is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** holo creates `/home/user/holo/infra` with `.holo-stack`, registers it as `infra`, logs that, and creates `autoheal/compose.yml` in it

#### Scenario: No stack registered yet

- **GIVEN** no stack is registered and `stacks_dir` is set
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates and registers `infra`, and creates `caddy/compose.yml` in it

#### Scenario: Infra named but not registered

- **GIVEN** `infra` is not registered and `stacks_dir` is set
- **WHEN** the user runs `holo docker new infra/caddy --template caddy`
- **THEN** holo creates and registers `infra`, and creates `caddy/compose.yml` in it

#### Scenario: Folder already there

- **GIVEN** `infra` is not registered and `<stacks_dir>/infra` exists
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo fails with an error that names `holo stack add infra`, and creates and registers nothing

#### Scenario: A check fails first

- **GIVEN** `infra` is not registered
- **WHEN** the user runs `holo docker new Caddy --template caddy`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates no stack

#### Scenario: Infra registered elsewhere

- **GIVEN** the stack `infra` is registered at `/srv/infra`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `/srv/infra/caddy/compose.yml`

### Requirement: Services of a disabled stack

`holo docker ls` SHALL list every service of a disabled stack as `disabled` on stdout. It SHALL note on stderr that the stack is disabled and that `holo docker up` skips it. `holo docker new`, `enable`, `disable` and `override` SHALL work in a disabled stack as in any other.

#### Scenario: List a disabled stack

- **GIVEN** the disabled stack `media` with the enabled service `plex`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout has the line `disabled  plex`, and stderr notes that `media` is disabled

### Requirement: Toggle a service of a disabled stack

When the stack of the service is disabled, `holo docker enable` and `holo docker disable` SHALL still change the service. After a change, holo SHALL say that the stack is disabled and to run `holo stack enable <stack>`, then `holo docker up <stack>`. When nothing changes, holo SHALL also note that the stack is disabled.

#### Scenario: Service of a disabled stack

- **GIVEN** the registered stack `media` is disabled and has `plex`
- **WHEN** the user runs `holo docker disable plex`
- **THEN** `plex/.disabled` exists, and holo logs that `media` is disabled and to run `holo stack enable media`, then `holo docker up media`

#### Scenario: Already in that state

- **GIVEN** the disabled stack `media` whose service `plex` is disabled
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo notes that `media/plex` is already disabled and that `media` is disabled

### Requirement: Terminal interrupt and quit in the override editor

While the override editor runs, holo SHALL ignore SIGINT and SIGQUIT.
The editor SHALL remain in the foreground process group so it can handle
those signals. Default handling in holo SHALL resume after the editor
exits.

#### Scenario: Editor handles Ctrl-C and saves

- **WHEN** the terminal sends SIGINT while the editor is open, and the editor saves and exits successfully
- **THEN** holo validates the changed override

### Requirement: Hangup or termination during an override edit

While the override editor runs, holo SHALL record unignored SIGHUP and SIGTERM (preserving inherited ignores) and wait for the editor to exit. On SIGTERM or SIGHUP targeting holo, holo SHALL forward the signal so the editor terminates without being orphaned behind `sh`. On interruption, holo SHALL remove only an unchanged skeleton it created, skip validation, and fail with an error naming the signal. Default handling SHALL resume after the editor exits.

#### Scenario: Terminal hangup without a save

- **GIVEN** holo created a skeleton
- **WHEN** the editor session ends after a terminal hangup or holo alone receives SIGHUP
- **THEN** holo stops the editor without leaving it orphaned, removes the skeleton, runs no Docker command, and fails with an error naming SIGHUP

#### Scenario: Termination after a save

- **WHEN** the editor has saved a change and holo alone receives SIGTERM
- **THEN** holo terminates the editor cleanly without leaving it orphaned, keeps the edited file, runs no Docker command, and fails with an error naming SIGTERM

### Requirement: Show managed containers

`holo docker ps [<stack>...]` SHALL query `docker ps -a --filter label=holo.managed=true` once without writing generated files or taking a stack lock. For selected stacks in order, it SHALL print aligned rows on stdout with service address, container name, state, and status, sorted by service and container name within each stack. Containers whose `working_dir` label names another existing folder SHALL be excluded. When none match, stdout SHALL stay empty and stderr SHALL note it.

#### Scenario: Containers across stacks

- **GIVEN** the registered stacks `infra` and `apps` have running managed containers `caddy` and `web`
- **WHEN** the user runs `holo docker ps`
- **THEN** stdout lists `infra/caddy` before `apps/web` with their container name, state, and status aligned in columns
- **AND** holo writes no `.compose.auto*.yml` files

#### Scenario: Container from another existing stack directory with the same name

- **GIVEN** `apps` is registered at `/srv/apps`, `/srv/old/apps` still exists, and a managed container carries `com.docker.compose.project=apps` and `com.docker.compose.project.working_dir=/srv/old/apps`
- **WHEN** the user runs `holo docker ps apps`
- **THEN** holo does not attribute that foreign container to `/srv/apps`

#### Scenario: Moved stack directory

- **GIVEN** `apps` is registered at `/srv/apps`, `/srv/old/apps` no longer exists, and a managed container carries `com.docker.compose.project=apps` and `com.docker.compose.project.working_dir=/srv/old/apps`
- **WHEN** the user runs `holo docker ps apps`
- **THEN** holo attributes the container to `apps`

#### Scenario: Named single stack

- **GIVEN** the registered stacks `infra` and `apps` both have managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout lists only the containers of `apps`, without a `apps/` prefix

#### Scenario: No matching containers

- **GIVEN** a registered stack `apps` has no managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout is empty and stderr notes that no containers were found

### Requirement: Show service logs

`holo docker logs <service>` SHALL find the single managed container of that service (or of `--compose-service <name>`) and run `docker logs` with inherited stdio, forwarding `-f`/`--follow`, `-t`/`--timestamps`, `--tail <n>`, and `--since <time>`, and exiting with `docker`'s exit code. It SHALL fail when zero or more than one container matches, or when `--tail` is neither `all` nor digits.

#### Scenario: Stream logs with flags

- **GIVEN** the registered stack `apps` has a managed container `web` for service `web`
- **WHEN** the user runs `holo docker logs web --tail 50 --since 10m -t`
- **THEN** holo runs `docker logs -t --tail=50 --since=10m web` with inherited stdio and returns its exit code

#### Scenario: Helper service logs

- **GIVEN** `infra/dockflare` has a managed container `dockflare-cloudflared` for Compose service `dockflare-cloudflared`
- **WHEN** the user runs `holo docker logs dockflare --compose-service dockflare-cloudflared`, or `holo docker logs infra/dockflare-cloudflared`, or `holo docker logs dockflare-cloudflared`
- **THEN** holo runs `docker logs dockflare-cloudflared`

#### Scenario: No container for service

- **GIVEN** `apps/web` has no managed container
- **WHEN** the user runs `holo docker logs web`
- **THEN** holo fails with an error naming `apps/web` and `holo docker up apps`

#### Scenario: Multiple replicas for logs

- **GIVEN** `apps/web` has two managed containers `web-1` and `web-2`
- **WHEN** the user runs `holo docker logs web`
- **THEN** holo fails with an error listing both container names

### Requirement: Restart a service

`holo docker restart <service>` SHALL find the managed container(s) of that service (or of `--compose-service <name>`), log a step, run `docker restart` on them, and log completion. It SHALL fail when no container matches and SHALL write no generated Compose files.

#### Scenario: Restart a running service

- **GIVEN** `apps/web` has a managed container `web`
- **WHEN** the user runs `holo docker restart web`
- **THEN** holo runs `docker restart web` and logs that `apps/web` restarted

#### Scenario: No container to restart

- **GIVEN** `apps/web` has no managed container
- **WHEN** the user runs `holo docker restart web`
- **THEN** holo fails with an error naming `apps/web` and `holo docker up apps`, and does not run `docker restart`

### Requirement: Run a command in a service container

`holo docker exec <service> -- <command...>` SHALL find the single running managed container of that service (or of `--compose-service <name>`) and run `docker exec -i` with inherited stdio, adding `-t` only when `--no-tty` is unset and both stdin and stdout are terminals, forwarding `--user` and `--workdir`, and exiting with `docker`'s exit code. It SHALL fail when no container matches, several match, or the container is not running, and SHALL never log `<command>` arguments.

#### Scenario: Run a command without a TTY

- **GIVEN** `apps/web` has a running managed container `web`
- **WHEN** the user runs `holo docker exec -u root -w /app -T web -- sh -c 'exit 7'`
- **THEN** holo runs `docker exec -i --user=root --workdir=/app web sh -c 'exit 7'` with inherited stdio and exits with code 7

#### Scenario: Container is stopped

- **GIVEN** `apps/web` has a managed container `web` in state `exited`
- **WHEN** the user runs `holo docker exec web -- sh`
- **THEN** holo fails with an error that `web` is not running and names `holo docker up apps`, without running `docker exec`

#### Scenario: Command arguments stay out of logs

- **GIVEN** `apps/web` has a running managed container `web`
- **WHEN** the user runs `holo -vv docker exec web -- env-check example-secret-arg`
- **THEN** holo's own logs on stderr do not contain `example-secret-arg`

### Requirement: Terminal interrupts while waiting for Docker

When holo can read the inherited signal settings, `holo docker logs` and `holo docker exec` SHALL wait for the Docker client to finish after SIGINT or SIGQUIT reaches the foreground process group. Holo SHALL return the client's exit code or 128 plus its terminating signal.

If the calling shell ignores SIGINT or SIGQUIT, holo SHALL preserve that choice for each signal when starting the Docker client. If holo cannot determine the inherited settings, it SHALL leave both signals unchanged.

#### Scenario: Stop following logs

- **GIVEN** the Docker client handles SIGINT and exits successfully
- **WHEN** the user presses Ctrl-C while following logs
- **THEN** holo waits for the client's final output and exits with 0

#### Scenario: Interrupt exec without a terminal

- **GIVEN** the Docker client handles SIGQUIT and exits with 7
- **WHEN** the foreground group receives SIGQUIT during `holo docker exec -T web -- date`
- **THEN** holo waits and exits with 7

### Requirement: Managed files from a repository

A file from a repository template SHALL begin with the line `# holo-template: repo=<owner>/<repo> template=<template> version=<release> service=<name> sha256=<hex>`, then an LF. `<release>` is the release that the text came from, as `MAJOR.MINOR.PATCH`, and `<hex>` is the lowercase SHA-256 of every byte after that LF. holo SHALL recognize the line by the same rules as for a built-in template, with these five fields in order. Such a file SHALL never count as one from a built-in template.

#### Scenario: Header of a service from a repository

- **GIVEN** the stack `media` is registered, and release `v1.4.0` of `l3uddz/holo-templates` has the template `plex`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** the first line of `plex/compose.yml` is `# holo-template: repo=l3uddz/holo-templates template=plex version=1.4.0 service=plex sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: Built-in name with a repository

- **GIVEN** a `compose.yml` in the stack `media` whose valid first line holds `repo=example/templates template=caddy`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo does not treat the service as an infra template, and deploys the stack

#### Scenario: Wrong version form

- **GIVEN** a first line with `repo=example/templates` and `version=7`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that file with the fixed message for a malformed header, and leaves it unchanged

### Requirement: Top-level sequence override files

An edit flag SHALL refuse a `compose.local.yml` whose top level is a YAML sequence (starting with `- `) rather than a mapping, naming the file and line number and leaving the file unchanged.

#### Scenario: Top-level sequence file refused

- **GIVEN** `compose.local.yml` starts with `- services:` as a top-level YAML sequence
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo refuses the file with its path and line number and writes nothing

### Requirement: Built-in template questions and answers

A built-in template with questions (`caddy`) SHALL accept `--set <question>=<answer>`, prompt on a terminal (or take defaults without one), validate `--set` and collect answers before creating or registering `infra`, and write `# holo-answers: <json>` on line 3 (counted in the header checksum). Built-in templates without questions (`dockflare`, `autoheal`) SHALL refuse `--set` and create nothing.

#### Scenario: Built-in template with a question

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** holo creates `caddy/compose.yml` in `infra` with HTTP/3 enabled and sends no network request

#### Scenario: Built-in template without questions refuses --set

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare --set http3=true`
- **THEN** holo fails with an error that the built-in template `dockflare` has no questions and takes no `--set`, and creates nothing

### Requirement: Caddy HTTP/3 option

The built-in `caddy` template SHALL define a `yes-no` question `http3` with default `false`. When `http3` is `false`, `caddy/compose.yml` SHALL omit `443/udp` and set `holo.caddy.servers.protocols: "h1 h2"`, and post-create next steps SHALL omit UDP 443. When `http3` is `true`, `caddy/compose.yml` SHALL publish `443/udp`, omit `holo.caddy.servers.protocols`, and note `net.core.rmem_max`/`net.core.wmem_max` tuning in its comments and post-create next steps.

#### Scenario: Default HTTP/3 disabled

- **GIVEN** one stack is registered
- **WHEN** a script runs `holo docker new caddy --template caddy` without `--set`
- **THEN** `caddy/compose.yml` publishes `80/tcp` and `443/tcp`, does not publish `443/udp`, and sets the label `holo.caddy.servers.protocols: "h1 h2"` on the `caddy` service

#### Scenario: HTTP/3 enabled

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** `caddy/compose.yml` publishes `80/tcp`, `443/tcp`, and `443/udp`, does not set `holo.caddy.servers.protocols`, and its comments mention `net.core.rmem_max` and `net.core.wmem_max`

#### Scenario: Created from the template with HTTP/3 on

- **GIVEN** `media` is the only registered stack
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `net.core.rmem_max`, `net.core.wmem_max`, `install -d -o`, `public_ip`, `Zone: Zone: Read`, `Zone: DNS: Edit`, `holo docker up infra`, and `holo.ingress: direct`
