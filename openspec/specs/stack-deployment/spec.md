# stack-deployment Specification

## Purpose

Define what `holo docker up`, `down`, and `config` do to the host and to Docker, in which order, and how they keep secrets out of holo's output.

## Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR when the stack needs it, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a registered stack `stack` with enabled services and no containers yet, a service image from `ghcr.io`, no `GHCR_TOKEN`, no `docker_gid`, and no `holo_stack` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.next.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json`
  6. `docker network ls --format {{.Name}}`
  7. `docker network create --label holo.managed=true --label holo.stack=stack --label com.docker.compose.project=stack holo_stack`
  8. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml pull`
  9. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  10. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans`
  11. `docker network ls --filter label=holo.managed=true --format {{.Name}}\t{{.Label "holo.stack"}}\t{{.Label "holo.ingress.network"}}\t{{.Label "holo.link"}}`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** holo never runs `docker image prune`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route and a service image from `ghcr.io`, both the Cloudflare and GHCR tokens, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before the GHCR login and `docker compose … pull`

### Requirement: Host checks are optional on up

When `up` cannot read the resolved configuration, or it names no project, holo SHALL warn, skip the project folder check, the network check, the bind-mount paths, the DNS records, and the removal of replaced images, and continue with the network. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

#### Scenario: Configuration cannot be read

- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo warns that it skips the host checks, runs no `docker ps` for the project, sends no Cloudflare request, still creates the network, pulls, and starts the stack, and runs no `docker image rm`

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, read the resolved configuration with `docker compose … config --format json` for the project folder check, then run `docker compose … down --remove-orphans`. When it manages DNS records, it SHALL first run `docker compose … --profile * config --format json`, and write no ingress file. It SHALL keep the stack's own default and ingress networks, because a controller may still be attached to its ingress networks.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network create`, `connect`, `disconnect` or `rm` for the stack's own networks

#### Scenario: Down without DNS records

- **GIVEN** `public_ip` is not set
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs one `docker compose … config --format json`, without `--profile *`, and the `docker ps` of the project folder check before `docker compose … down`

### Requirement: Validate with config

`holo docker config` SHALL generate files, run `docker compose … config --quiet`, read the resolved config, validate `holo.networks` and network collisions, plan `.compose.auto.networks.yml` and `.compose.auto.ingress.yml`, and re-validate any written override before logging `configuration is valid`. Unreadable config or invalid `holo.networks` SHALL fail and clear stale overrides. `config` SHALL list no controller networks; only `up` does, and a failed listing SHALL fail `up`.

#### Scenario: Valid stack

- **WHEN** the user runs `holo docker config` on a valid stack
- **THEN** holo changes no container, image, or network, and logs `configuration is valid`

#### Scenario: Stack with link networks

- **GIVEN** stack `apps` has a service with `holo.networks: "postgres"` and no `holo.ingress`
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo writes `.compose.auto.networks.yml`, validates again with `-f .compose.auto.networks.yml`, and logs `configuration is valid`

#### Scenario: Failed discovery fails up on a controller stack

- **GIVEN** `infra` has `dockflare-cloudflared` with `holo.ingress.controller: tunnel`, and `docker network ls` fails during discovery
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo fails before `docker compose pull`, without recreating `dockflare-cloudflared`
- **AND** `holo docker config infra` runs no `docker network ls` and succeeds

### Requirement: Docker network

For stack `<stack>`, holo SHALL look for `<docker_network>_<stack>` by exact name in `docker network ls --format {{.Name}}`, never by pattern or ID prefix. When missing, holo SHALL create it with `docker network create --label holo.managed=true --label holo.stack=<stack> --label com.docker.compose.project=<project> <docker_network>_<stack>`, with the project label only as Compose project label on stack networks allows. When `docker network ls` fails, holo SHALL fail without creating a network.

#### Scenario: First deploy of stack apps

- **GIVEN** `holo_apps` does not exist, `docker_network` is `holo`, and `apps` resolves to the project `apps`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network with `docker network create --label holo.managed=true --label holo.stack=apps --label com.docker.compose.project=apps holo_apps`

#### Scenario: Similar network name

- **GIVEN** a network `axb_apps` exists and `docker_network` is `a.b`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates the network `a.b_apps`

### Requirement: Bind-mount paths

Before `up`, holo SHALL create each missing bind-mount source of the resolved configuration that lies strictly inside `data_dir`. A source whose last path part contains a `.` SHALL count as a file, so holo creates only its parent directory. holo SHALL leave alone every path that already exists (including files, sockets, and broken symlinks), paths outside `data_dir`, and paths with `..`. Unreadable parent permissions SHALL fail, and dangling symlink parents SHALL stay preserved.

#### Scenario: Paths inside and outside the data directory

- **GIVEN** the default `data_dir` `/opt` and bind sources `/opt/app/config`, `/opt/app/app.conf`, and `/srv/other`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates `/opt/app/config` and `/opt/app`, and does not create `/srv/other`

#### Scenario: Permission denied checking a bind-mount path

- **GIVEN** a parent directory inside `data_dir` denies search permission when checking a bind source
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails with the permission error instead of skipping the path

### Requirement: GHCR login

When `up` needs the GHCR login and `GHCR_TOKEN` is set in the environment, with `holo env` or in `.env`, holo SHALL run `docker login ghcr.io -u <user> --password-stdin` with the token on stdin. For both names, holo SHALL take the first non-empty value from the environment, then `holo env`, then `.env`. Without `GHCR_USER`, the user SHALL be the current OS user, and holo SHALL fail if that is unknown. Logs and errors SHALL show the user masked. Without a token, holo SHALL skip the login.

#### Scenario: Token in the stack's .env

- **GIVEN** a service image `ghcr.io/owner/app:v1`, and the stack's `.env` holds `GHCR_USER=someone` and `GHCR_TOKEN=<token>`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the token on stdin
- **AND** the token appears in no argument, log line, or error
- **AND** holo logs the user masked, as `logging in to ghcr.io as ********`

#### Scenario: Token stored with holo env

- **GIVEN** a service image from `ghcr.io`, `holo env set GHCR_TOKEN <token>` and `holo env set GHCR_USER someone` ran, and the stack's `.env` holds another `GHCR_TOKEN`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the stored token on stdin

### Requirement: Secrets stay out of the output

holo SHALL never print, log or put in errors the output of `docker compose config --format json` or of the service listing, and SHALL discard their stderr, because they can hold resolved secrets. It SHALL skip a `.env` line that it cannot parse, warn only with the number of skipped lines, and never show the line. For a forwarded Docker line that contains `failed to read `, holo SHALL keep the file and any `line N`, hide the rest, and drop the later lines of that command.

#### Scenario: Secret in the resolved configuration

- **GIVEN** the resolved configuration holds a secret value
- **WHEN** the user runs `holo -vv docker up`
- **THEN** the secret appears nowhere on stdout or stderr

#### Scenario: Unparsable .env line

- **GIVEN** the stack's `.env` holds a line that cannot be parsed
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it ignored 1 line, without showing it

#### Scenario: Compose rejects an env file

- **GIVEN** line 2 of the stack's `.env` opens a quoted value and never closes it
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows Compose's `failed to read <path>/.env: line 2` without the value, and exits 1

#### Scenario: Compose error over several lines

- **GIVEN** a service env file's `${KEY:?…}` message expands a value of two lines
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows the file of Compose's `failed to read` line, and neither line of the value

#### Scenario: Prefixed Compose error over several lines

- **GIVEN** Compose prints `Error: failed to read /srv/app/.env: line 2: unterminated quoted value "secret` followed by `secret-line-2`
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows `Error: failed to read /srv/app/.env: line 2` with the redaction notice and shows neither `secret` nor `secret-line-2`

#### Scenario: Env-file error without a colon separator

- **GIVEN** Compose prints `failed to read /srv/app/.env secret-value` without `: `
- **WHEN** the user runs `holo docker config`
- **THEN** holo hides the text after `failed to read ` with the redaction notice and drops any later lines

#### Scenario: Value with a broken interpolation

- **GIVEN** a label of a service holds `s3cret-${`
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows Compose's `invalid interpolation format for` line with the label's field, hides the rest and drops the later lines, so no line of the value shows, and exits 1

### Requirement: Validate the ingress file

When `holo docker config` writes `.compose.auto.ingress.yml` from the resolved configuration, it SHALL run `docker compose … config --quiet` once more with that file, before it logs `configuration is valid`.

#### Scenario: Stack with a tunnel route

- **GIVEN** a stack where one service asks for a public route, `public_domain` is set, and `docker_gid` is not set
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.next.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --quiet`
  4. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  5. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json`
  6. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml config --quiet`

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that service names must be unique across registered stacks. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** the stack `home` has `web` and the registered stack `media` has `web`
- **WHEN** the user runs `holo docker up home`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys `home`

### Requirement: Tunnel routes on up

`holo docker up` SHALL write the ingress file from the resolved configuration that it reads to prepare the host, before it checks the networks. When that configuration cannot be read, holo SHALL deploy without routes, as with the other host checks. When holo wrote the ingress file, `up` SHALL run every later Compose command with it.

#### Scenario: Deploy with a route

- **GIVEN** a stack where one service asks for a public route, `public_domain` is set, and the networks `holo` and `holo_tunnel` exist
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull` and then `up -d --remove-orphans` with the same files

### Requirement: Tunnel network

When `.compose.auto.ingress.yml` for `<stack>` declares `<tunnel_network>_<stack>` for this stack's services, `up` SHALL create it when its exact name is missing from `docker network ls`, with `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=<stack> --label com.docker.compose.project=<project> <tunnel_network>_<stack>`. `up` SHALL NOT create another stack's network. `down` SHALL keep it.

#### Scenario: First routed deploy

- **GIVEN** `holo_apps` exists, `holo_tunnel_apps` does not, `apps` resolves to the project `apps`, and one service in `apps` gets a public route
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=apps --label com.docker.compose.project=apps holo_tunnel_apps`

#### Scenario: Stack without routes

- **GIVEN** no service in `apps` joins the tunnel network
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network create` for `holo_tunnel_apps`

### Requirement: Variables set in two places

`holo docker up` and `holo docker config` SHALL warn once for each variable that `holo env` stores and the stack's `.env` also sets. The warning SHALL name the variable, the `.env` file, and the source `docker compose` uses: the environment when it sets the name, else `holo env`. It SHALL show no value. `config` SHALL read `.env` only when variables are stored, and only warn when it cannot read it.

#### Scenario: Token in both places

- **GIVEN** `holo env` stores `TUNNEL_TOKEN` and the stack's `.env` sets `TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that `TUNNEL_TOKEN` is set by `holo env` and in `.env`, and that `holo env` wins
- **AND** neither value appears in the output

#### Scenario: The environment also sets it

- **GIVEN** the same variables, and `TUNNEL_TOKEN=other` in holo's environment
- **WHEN** the user runs `holo docker config`
- **THEN** the warning says that the environment's value wins

#### Scenario: Down reads no .env

- **WHEN** the user runs `holo docker down`
- **THEN** holo neither reads the stack's `.env` nor warns about it

### Requirement: Docker socket GID

Before `up`, `down`, or `config` runs Compose for a stack, and only while `docker_gid` is unset, holo SHALL run `docker context inspect --format {{.Endpoints.docker.Host}}`. holo SHALL pass the socket's group ID as `HOLO_DOCKER_GID` to its `docker` commands for that stack only when four things hold:
- the output is `unix://<path>`;
- `<path>` is the same socket file as `/var/run/docker.sock`;
- it is owned by uid 0;
- its group may read and write it.

#### Scenario: Default rootful socket

- **GIVEN** `docker_gid` is unset, and the endpoint is `unix:///var/run/docker.sock`, a socket owned by `root:docker` with mode 660 and the GID 989
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs with `HOLO_DOCKER_GID=989`

#### Scenario: Same socket through another path

- **GIVEN** `/var/run` is a link to `/run`, and the endpoint is `unix:///run/docker.sock`
- **WHEN** the user runs `holo docker config`
- **THEN** holo treats it as `/var/run/docker.sock` and passes its GID

#### Scenario: Other socket

- **GIVEN** `docker_gid` is unset, and the endpoint is a root-owned socket at another path
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`, because the template mounts `/var/run/docker.sock`

#### Scenario: Preference or environment set

- **GIVEN** `docker_gid` is `1001`, or `HOLO_DOCKER_GID` is `1001` in holo's environment
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker context inspect`, and `docker` runs with `HOLO_DOCKER_GID=1001`

#### Scenario: Remote endpoint

- **GIVEN** `DOCKER_HOST` is `ssh://admin@192.0.2.1` and `docker_gid` is unset
- **WHEN** the user runs `holo docker config -vv`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`, and no log line contains `admin` or `192.0.2.1`

#### Scenario: Socket its group cannot use

- **GIVEN** the endpoint is `/var/run/docker.sock`, owned by root with mode 600, or owned by the user who runs holo, as with rootless Docker
- **WHEN** the user runs `holo docker config`
- **THEN** `docker compose` runs without `HOLO_DOCKER_GID`

#### Scenario: Inspect fails

- **GIVEN** `docker_gid` is unset, `docker context inspect` fails, and no service uses `HOLO_DOCKER_GID`
- **WHEN** the user runs `holo docker up`
- **THEN** holo continues without `HOLO_DOCKER_GID`, and runs the later steps as before

#### Scenario: Every stack is checked

- **GIVEN** two registered stacks and `docker_gid` unset
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs `docker context inspect` once for each stack

### Requirement: Direct network

When `.compose.auto.ingress.yml` for `<stack>` declares `<direct_network>_<stack>` for this stack's services, `up` SHALL create it when its exact name is missing from `docker network ls`, with `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=<stack> --label com.docker.compose.project=<project> <direct_network>_<stack>`, after any tunnel network. `up` SHALL NOT create another stack's network. `down` SHALL keep it.

#### Scenario: First direct deploy

- **GIVEN** `holo_media` exists, `holo_direct_media` does not, `media` resolves to the project `media`, and one service in `media` gets a direct route
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=media --label com.docker.compose.project=media holo_direct_media`, before `docker compose pull`

#### Scenario: Shared name

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo fails before creating any network because `tunnel_network` and `direct_network` must be distinct

#### Scenario: Stack without direct routes

- **GIVEN** no service in `media` joins the direct network
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs no `docker network create` for `holo_direct_media`

### Requirement: Docker output stays off stdout

holo SHALL send the output of the `docker` commands whose output it shows, such as `pull` and `up -d`, to stderr. Of the output of `pull`, it SHALL hide the progress lines of single layers, which start with a layer ID of 12 lowercase hexadecimal digits, and show every other line. It SHALL print nothing of the `docker` commands whose output it reads, such as `config`, `ps`, `inspect` and `image rm`, and SHALL discard their stderr. Stdout SHALL hold only command results.

#### Scenario: Pull output

- **GIVEN** `docker compose pull` prints `Pulled`
- **WHEN** the user runs `holo docker up`
- **THEN** the line appears on stderr, and stdout stays empty

#### Scenario: Layer progress of a pull

- **GIVEN** `docker compose pull` prints `Image example/app:1 Pulling`, then progress lines of single layers such as `7eaa652d74a4 Downloading 1.081MB`, then `Image example/app:1 Pulled`
- **WHEN** the user runs `holo docker up`
- **THEN** stderr shows the two `Image` lines and no line that starts with a 12-digit hexadecimal layer ID

#### Scenario: Removal output

- **GIVEN** `docker image rm` prints `Deleted: sha256:1111…`
- **WHEN** the user runs `holo docker up`
- **THEN** that line appears on neither stdout nor stderr

### Requirement: The stack's images around up -d

Right before `up -d`, holo SHALL note the image ID and reference of each service container (not one-off) of the stack's Compose project, as the resolved configuration names it. After `up -d` it SHALL note the image IDs of all the project's containers, one-offs included. These commands SHALL get the same environment as `docker compose`. If the listing is incomplete, holo SHALL warn and remove no image.

#### Scenario: Containers listed

- **GIVEN** the resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** right before `docker compose … up -d`, holo runs `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`, then `docker container inspect` with the IDs it printed

#### Scenario: Same environment as Compose

- **GIVEN** `holo env` stores a variable
- **WHEN** the user runs `holo docker up`
- **THEN** every `docker ps`, `docker container inspect`, `docker image ls`, `docker image inspect` and `docker image rm` of this step gets that variable and the `HOLO_*` variables, as `docker compose` does

#### Scenario: Project of another directory

- **GIVEN** a container of the project `stack` has the label `com.docker.compose.project.working_dir` of another directory that still exists
- **WHEN** the user runs `holo docker up`
- **THEN** the project folder check fails `up` before the pull, and holo runs no command of this step

#### Scenario: Moved stack

- **GIVEN** the project's containers have the label of the stack's old folder, which no longer exists
- **WHEN** the user runs `holo docker up` and the stack replaced an image
- **THEN** holo removes the replaced image

#### Scenario: One-off container

- **GIVEN** before `up -d` the project has a one-off container of `docker compose run`, which is gone after `up -d`
- **WHEN** the user runs `holo docker up`
- **THEN** holo does not remove the image of that container

#### Scenario: Incomplete listing

- **GIVEN** `docker ps` or `docker container inspect` fails, or `docker container inspect` prints no valid line for a listed container
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, runs no `docker image rm`, and `up` succeeds

#### Scenario: First deploy

- **GIVEN** the stack has no containers before `up -d`
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the containers once, before `up -d`, and runs no `docker container inspect` and no `docker image rm`

#### Scenario: Failed start

- **GIVEN** `docker compose … up -d` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists no containers after it, runs no `docker image rm`, and fails

### Requirement: Which replaced images holo removes

A candidate SHALL be an image ID noted before `up -d` and not after that `docker image ls -a -q --no-trunc` still lists. holo SHALL remove it when it has no tag. A candidate with one tag SHALL go only when a service container of the stack used it by that plain tag, not by an ID or digest, and the tag still resolves to its ID. Any other tag, or a digest reference among its tags, SHALL keep it. A failed lookup SHALL keep every candidate. holo SHALL never run `docker image prune`.

#### Scenario: Old image already gone

- **GIVEN** two candidates, and the containerd image store already dropped one of them because a build moved its tag
- **WHEN** the user runs `holo docker up`
- **THEN** holo inspects only the other candidate, removes it as the rules say, and logs no warning

#### Scenario: Image listing fails

- **GIVEN** there are candidates, and `docker image ls -a -q --no-trunc` fails or prints a line that is not an image ID
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, and `up` succeeds

#### Scenario: Update by pull

- **GIVEN** before `up -d` the container `app` uses `sha256:1111…` of `example/app:1`, after `up -d` it uses `sha256:2222…`, and `sha256:1111…` has no tag left
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes `sha256:1111…`, and not `sha256:2222…`, and resolves no reference for it

#### Scenario: New tag in the Compose file

- **GIVEN** the Compose file changed `docker.io/example/app:1` to `example/app:2`, and the old image's only tag is `example/app:1`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker image inspect --format {{.Id}}` with that reference, which prints the old image's ID, and removes the old image, whether it was pulled or built on this host
- **AND** the debug log shows that command with the reference masked

#### Scenario: The old tag names another image

- **GIVEN** the old image has one tag, and the reference the container used resolves to another image ID
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image, and still removes the other candidates it chose

#### Scenario: Old tag cannot be resolved

- **GIVEN** two candidates, and resolving the old tag of one of them fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes neither, logs at `info` that it keeps the replaced images, and `up` succeeds

#### Scenario: Image used by its ID

- **GIVEN** the service used `image: "01234567"`, a prefix of the old image's ID, then switched to another image, and the old image has the tag `example/app:rollback`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image

#### Scenario: Untagged image used by its ID

- **GIVEN** the service used `image: "0123"`, a prefix of the old image's ID, then switched to another image, and the old image has no tag
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes the old image

#### Scenario: Another tag on the old image

- **GIVEN** the old image also has the tag `example/app:stable`, which no service container of the stack used
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image

#### Scenario: Image pinned by digest

- **GIVEN** the service used `example/app:1@sha256:aaaa…`, and the old image still has the tag `example/app:1`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image, because the stack used the digest and not the tag

#### Scenario: Images outside the stack

- **GIVEN** the host has images that no service container of the stack used before `up -d`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker image rm` only with the IDs of candidates it chose, and never runs `docker image prune`

#### Scenario: Down removes no image

- **WHEN** the user runs `holo docker down`
- **THEN** holo runs no `docker image rm` and no `docker image prune`

### Requirement: Declared services keep their images

holo SHALL keep a candidate that a service in the resolved configuration that `up` read still names, also when the service has no container: by an `image` that is an ID or ID prefix of the candidate; by a digest reference that a service container of the stack used the candidate by; or by a plain tag that such a container used and that still resolves to the candidate. holo SHALL look up no service's `image` for this.

#### Scenario: Service scaled to zero

- **GIVEN** the service `worker` uses `local/worker:1` with `pull_policy: never`, and its `deploy.replicas` changed to `0`, so `up -d` removed its only container
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/worker:1`, and scaling `worker` back to one later finds it

#### Scenario: Service scaled to zero that names its image by ID

- **GIVEN** the service `worker` uses `image: "sha256:1111…"`, or the ID prefix `1111`, of an image without a tag, and its `deploy.replicas` changed to `0`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps that image, and runs no `docker image inspect --format {{.Id}}`

#### Scenario: Pulled image that another service names by ID

- **GIVEN** a pull moved `example/app:1` of the service `app` from `sha256:1111…` to a new image, and the service `worker`, with no replicas, uses `image: "sha256:1111…"`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps `sha256:1111…`

#### Scenario: Service image missing from the host

- **GIVEN** a service with `pull_policy: never`, `deploy.replicas: 0` and an `image` that is not on the host, and another service replaced its image with one tag
- **WHEN** the user runs `holo docker up`
- **THEN** holo looks up no reference of that service, and removes the replaced image as the rules say

### Requirement: Image mounts keep every image

When holo has chosen images to remove, it SHALL list and inspect all the host's containers after `up -d`, for their mount types only, with the same validation as the stack's listing. When a container has a mount of type `image`, holo SHALL remove no image and log at `info` that it keeps the replaced images. When the listing fails or is incomplete, holo SHALL try it once more, and if that fails too, warn and remove no image.

#### Scenario: Image mount on the host

- **GIVEN** holo has chosen an image to remove, and a container of any project has a mount of type `image`
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image and logs at `info` that it keeps the replaced images

#### Scenario: Host listing fails

- **GIVEN** holo has chosen an image to remove, and listing or inspecting the host's containers fails twice
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, and `up` succeeds

#### Scenario: Host listing fails once

- **GIVEN** holo has chosen an image to remove, and inspecting the host's containers fails once, as when a container exits during the listing
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the host's containers again, finds no image mount, and removes the image

### Requirement: How holo removes an image

holo SHALL remove each chosen image with `docker image rm --no-prune <image ID>`, without force, so that Docker keeps the image's parent images and refuses an image that a container uses. On success it SHALL log `removed image <short ID>` as a detail under the step, with the first 12 hex characters of the ID and never the image reference. A failed removal SHALL log at `debug` that holo could not confirm it, and SHALL never fail `up`.

#### Scenario: Removed

- **GIVEN** holo chose `sha256:1111…`
- **WHEN** `docker image rm --no-prune sha256:1111…` succeeds
- **THEN** holo logs `    removed image 111111111111` under `→ removing images the stack replaced`

#### Scenario: Docker refuses the removal

- **GIVEN** `docker image rm` fails, for example because another container still uses the image
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs at `debug` that it could not confirm the removal, and `up` succeeds

### Requirement: Private data directories

When holo creates a missing bind-mount directory inside `data_dir`, it SHALL create that directory, and each parent directory it has to make, with mode `0750`. The umask may only narrow that mode. A default ACL on the parent still applies, but grants named users and groups no more than read and enter. A setgid bit on the parent SHALL pass to the new directory as usual. holo SHALL not change the mode of a path that already exists.

#### Scenario: New directories are private

- **GIVEN** the umask `002` and a missing bind source `/opt/app/config`
- **WHEN** the user runs `holo docker up`
- **THEN** `/opt/app` and `/opt/app/config` have mode `0750`

#### Scenario: Existing directories keep their mode

- **GIVEN** `/opt/app` exists with mode `0755`
- **WHEN** the user runs `holo docker up` with a bind source `/opt/app`
- **THEN** `/opt/app` keeps mode `0755`

#### Scenario: Setgid parent

- **GIVEN** `data_dir` has the setgid bit
- **WHEN** holo creates a directory in it
- **THEN** the new directory has the setgid bit too, and otherwise mode `0750`

### Requirement: Image step result

After the removals, holo SHALL close the image step with `removed <n> replaced image(s)` at `info`, or with the note `no replaced images to remove` when it removed none. When holo keeps the replaced images for a reason, its warning or note SHALL close the step instead.

#### Scenario: One image removed

- **WHEN** holo removes one replaced image
- **THEN** the step closes with `✓ removed 1 replaced image(s)`

#### Scenario: Nothing to remove

- **GIVEN** the stack replaced no image, or Docker refused every removal
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs `· no replaced images to remove` right after `→ removing images the stack replaced`

### Requirement: Bind-mount step lines

When the stack has bind sources inside `data_dir`, holo SHALL log the step `ensuring bind-mount paths under <data_dir> exist`. Under it, holo SHALL list each path it checked, once, as `created <directory>` or `exists  <path>`: the file of a file source that exists, else the directory holo needs. It SHALL close the step with `bind-mount paths ready: <n> created, <m> existed`. Without such sources, holo SHALL log only the note `no bind-mount paths under <data_dir>`.

#### Scenario: Created and existing paths

- **GIVEN** bind sources `/opt/app/config`, which is missing, and `/opt/db`, which exists
- **WHEN** the user runs `holo docker up`
- **THEN** stderr shows `→ ensuring bind-mount paths under /opt exist`, `    created /opt/app/config`, `    exists  /opt/db` and `✓ bind-mount paths ready: 1 created, 1 existed`

#### Scenario: No bind mounts in the data directory

- **GIVEN** the stack has no bind source inside `data_dir`
- **WHEN** the user runs `holo docker up`
- **THEN** stderr shows `· no bind-mount paths under /opt` and no bind-mount step

### Requirement: Up on a stack with no services

When a stack has the marker `.holo-stack` but no service directory and no base `compose.yml`, such as a new stack from `holo stack new`, `holo docker up` SHALL log a `note` line that the stack has no services and that `holo docker down <stack>` stops the containers of removed services, run no `docker` command, and exit with success. When it acts on several stacks, holo SHALL then go on with the next one. Any other stack SHALL deploy as before.

#### Scenario: Up on a new stack

- **GIVEN** the registered stack `media` holds only `.holo-stack`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo logs that `media` has no services, runs no `docker` command, and exits with success

#### Scenario: Empty directory or all services disabled

- **GIVEN** a registered stack whose directory is empty because its mount is down, or a registered stack whose services are all disabled
- **WHEN** the user runs `holo docker up` for it
- **THEN** holo runs `docker compose … up -d --remove-orphans` as for any stack

#### Scenario: Up on every stack with a new one

- **GIVEN** the registered stacks `edge`, with a service, and `media`, which holds only `.holo-stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `edge`, notes that `media` has no services, and exits with success

### Requirement: One folder for each Compose project

Before `up` and `down` change Docker, holo SHALL list the project's containers and folder labels with the `docker compose` environment. If a label names a folder outside the stack folder, a folder inside another registered stack that lies inside the stack folder, or an unreadable folder, holo SHALL name the project and folder, give a fix, and fail before any further Docker command for the stack. holo SHALL ignore missing labels and vanished folders. A failed listing SHALL fail the command.

#### Scenario: Containers of another folder on up

- **GIVEN** the resolved configuration names the project `stack`, and one of its containers has the label `com.docker.compose.project.working_dir=/srv/other/stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}` after `docker compose … config --format json`
- **AND** holo fails with an error that names `stack` and `/srv/other/stack`, `holo stack rm`, `name:` and `docker compose -p stack down`
- **AND** holo runs no `docker network`, `login`, `pull` or `up -d` command, and sends no Cloudflare request

#### Scenario: Containers of another folder on down

- **GIVEN** a container of the project `stack` has the label of the folder `/srv/other/stack`
- **WHEN** the user runs `holo docker down`
- **THEN** holo fails with an error that names `stack` and `/srv/other/stack`, and runs no `docker compose … down`

#### Scenario: Containers of a nested registered stack

- **GIVEN** the registered stack `media` holds the folder of the registered stack `inner`, and a container of the Compose project `media` has the folder label of `inner`
- **WHEN** the user runs `holo docker up media` or `holo docker down media`
- **THEN** holo fails with an error that names `inner` and runs no `docker compose … up` or `docker compose … down`

#### Scenario: Folder that holo can't read

- **GIVEN** a container of the project has the label of a folder inside another user's home folder, which holo may not read
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails, as for any other folder

#### Scenario: The stack's own containers

- **GIVEN** each container of the project has the label of the stack folder, of a subfolder that belongs to the same stack, or of the stack folder through a link
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys the stack

#### Scenario: Folder gone or no label

- **GIVEN** a container of the project has the label of a folder that no longer exists, and another has no folder label
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys the stack

#### Scenario: Infra stack of another folder

- **GIVEN** a container of the project of the stack `infra` has the label of another folder
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo fails with an error that says only one user on a host keeps an infra stack, names `holo stack rm infra` and `docker compose -p infra down`, and says that a rename doesn't help

#### Scenario: Several stacks

- **GIVEN** the registered stacks `apps` and `media`, and a container of the project `apps` from another folder
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails at `apps`, and runs no `docker` command for `media`

#### Scenario: Listing fails

- **WHEN** `docker ps` fails during the check of `up` or `down`
- **THEN** holo fails, and runs no `docker compose … up -d` or `docker compose … down`

#### Scenario: Missing env file on down

- **GIVEN** a service of the stack names an `env_file` that does not exist, so `docker compose … config --format json` fails
- **WHEN** the user runs `holo docker down`
- **THEN** holo reads the project name with `docker compose … config --no-env-resolution --format json` and checks the project's folders as above

#### Scenario: Configuration cannot be read on down

- **WHEN** `docker compose … config --format json` and `docker compose … config --no-env-resolution --format json` both fail during `down`
- **THEN** holo warns that it can't check the project's folders, runs no `docker ps`, and still runs `docker compose … down --remove-orphans`

#### Scenario: Project named by hand

- **GIVEN** the stack `tools` in the folder `tools`, whose resolved configuration names the project `stack`, and a container of `stack` from another folder
- **WHEN** the user runs `holo docker up tools`
- **THEN** holo fails with an error that says the project name comes from `name:` or `COMPOSE_PROJECT_NAME` and to change it
- **AND** the error does not suggest `holo stack add`

#### Scenario: Other folder is a registered stack

- **GIVEN** a container of the project from the folder of the registered stack `apps`
- **WHEN** the user runs `holo docker down`
- **THEN** holo fails with an error that names the registered stack `apps`
- **AND** the error does not suggest `docker compose -p`

### Requirement: Generated files after a refused project

When the project folder check of `up` or `down` refuses the stack, the stack's generated files under the hidden (`.compose.auto.yml`, `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, `.compose.auto.ingress.yml`), staged, and former names SHALL be as they were before the command. holo SHALL put back each file it changed or removed and remove each file it created. When holo can't put a file back, it SHALL warn and still fail with the refusal.

#### Scenario: A refusal leaves the generated files

- **GIVEN** the stack folder holds `.compose.auto.yml`, `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, and `.compose.auto.ingress.yml`, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and all four files hold the same bytes as before

#### Scenario: A refusal leaves no new generated file

- **GIVEN** the stack folder holds no generated file, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the stack folder still holds no generated file

#### Scenario: A refusal restores files removed during migration

- **GIVEN** the stack holds regular files under the former generated names, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, restores the three former files with their original bytes, and removes any hidden generated files it created

### Requirement: Generate line

holo SHALL log `generated .compose.auto.yml for network <network> with <n> service(s)` as a finished step:
- for `holo docker config`, right after it writes the files;
- for `holo docker up`, once the project folder check passes or holo skips the host checks, and never when the check refuses the stack.

`holo docker down` SHALL log the line only at debug level.

#### Scenario: Refused up

- **GIVEN** a container of the stack's project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails and does not log the generate line

#### Scenario: Down

- **WHEN** the user runs `holo docker down`
- **THEN** holo logs `stack is down` without the generate line
- **AND** with `-v`, holo logs the generate line as a debug line

#### Scenario: Up and config

- **WHEN** the user runs `holo docker up` or `holo docker config` on a stack without a clash
- **THEN** holo logs the generate line

### Requirement: Interrupted Docker deployment commands

During `holo docker up`, `down` or `config`, caught SIGINT, SIGTERM or SIGHUP (preserving inherited ignores) SHALL stop holo at the next safe point. Holo SHALL send the signal once to the active Docker command and wait for it to exit. It SHALL write `interrupted by <signal>` to stderr and exit with 128 plus the signal number. An interrupted step SHALL start no fallback or later Docker step. A second signal SHALL force the active Docker command to stop and end holo at once.

#### Scenario: Ctrl-C interrupts a running Compose command

- **WHEN** the terminal sends SIGINT to holo during a Compose command
- **THEN** the Compose command receives one SIGINT and can stop normally
- **AND** holo waits for it to exit, writes `interrupted by SIGINT` to stderr, and exits with 130

#### Scenario: A signal targets holo alone

- **WHEN** SIGTERM or SIGHUP is sent to holo's PID during a Docker command
- **THEN** holo sends the signal to the Docker command and waits for it to exit
- **AND** holo writes `interrupted by SIGTERM` and exits with 143 for SIGTERM, or writes `interrupted by SIGHUP` and exits with 129 for SIGHUP

#### Scenario: Inherited SIGHUP ignore survives deployment

- **GIVEN** `holo docker up` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` is sent to holo during the deployment
- **THEN** holo does not treat `SIGHUP` as an interrupt and completes the deployment normally

#### Scenario: A service listing or route inspection is interrupted

- **GIVEN** the stack has generated auto, labels and ingress files
- **WHEN** a signal interrupts a service listing or a route inspection
- **THEN** holo starts no fallback listing or later Docker command
- **AND** the three files keep their original bytes and the staged auto file from this run is gone

#### Scenario: Interrupted before or after the containers change

- **GIVEN** `holo docker up` or `down` has replaced the stack's generated files
- **WHEN** a signal interrupts it before Compose starts to change the containers, such as during `pull`
- **THEN** holo puts back the generated files as they were before the command
- **AND** when the signal arrives once `docker compose up -d` or `down` has started, holo keeps the new files, because they describe what Docker runs

#### Scenario: A second signal arrives during shutdown

- **GIVEN** the active Docker command is still running after the first signal
- **WHEN** holo receives a second signal
- **THEN** holo force-stops the active Docker command and exits at once

### Requirement: Message on a second signal

When a second signal ends `holo docker up`, `down` or `config` at once, holo SHALL first write `interrupted by <signal>; stopped at once` to stderr, with the name of the second signal, and exit with 128 plus its number. holo SHALL skip the line rather than wait when stderr can't take it, such as a full pipe that nobody reads.

#### Scenario: Two SIGTERMs

- **GIVEN** the active Docker command is still running after a first SIGTERM
- **WHEN** holo receives a second SIGTERM
- **THEN** holo writes `✗ interrupted by SIGTERM; stopped at once` and exits with 143

### Requirement: No Docker usage text after an interrupt

Once holo has forwarded a signal to the active Docker command, it SHALL drop the Docker CLI's error for an unknown flag (a line that starts with `unknown flag:` or `unknown shorthand flag:`) and every later line of that command's output. It SHALL keep the lines before that error, and SHALL show such an error in full when no signal came.

#### Scenario: Docker prints its usage text after the signal

- **GIVEN** holo forwarded SIGTERM to `docker compose pull`
- **WHEN** the command prints `Image busybox:1.36 Interrupted`, then `unknown shorthand flag: 'f' in -f` and Docker's usage text
- **THEN** holo shows `Image busybox:1.36 Interrupted` under the step and none of the usage text

### Requirement: Staged auto file after a refusal or interrupt

holo SHALL never put back the staged auto file `.compose.auto.next.yml`. `up` and `config` SHALL remove a staged file that an earlier run left before their first interrupt check. When a refused or interrupted run puts back the generated files, it SHALL remove the staged file and put back the other generated files byte for byte.

#### Scenario: A leftover staged file

- **GIVEN** a killed run left `.compose.auto.next.yml` in the stack root
- **WHEN** a signal interrupts `holo docker up` before Compose starts to change the containers
- **THEN** holo puts back the other generated files and no `.compose.auto.next.yml` remains

### Requirement: Infra template services belong in the infra stack

`holo docker up` SHALL refuse a stack other than `infra` with an enabled service from an infra template before any `docker` command. The error SHALL name each such service and the move: `holo docker down <stack>`, `holo stack new infra` unless registered, the folder into `infra`, then `holo docker up`. `config` SHALL warn, and `down` SHALL work as before.

#### Scenario: Up of a stack with a Dockflare service

- **GIVEN** the registered stack `base` has the enabled service `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo fails with an error that names `base/dockflare`, the infra stack, `holo docker down base` and `holo stack new infra`, and runs no `docker` command

#### Scenario: Up of every stack

- **GIVEN** the stacks `base` and `infra` are registered, and `base` holds a service from the `caddy` template
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `infra`, then fails at `base` with that error

#### Scenario: Disabled template service

- **GIVEN** the stack `base` holds a disabled service from the `autoheal` template and no other template service
- **WHEN** the user runs `holo docker up base`
- **THEN** holo deploys `base`, because `up` does not deploy the disabled service

#### Scenario: Edited template file

- **GIVEN** the user edited the body of `base/dockflare/compose.yml`, and its `# holo-template:` line names the `dockflare` template
- **WHEN** the user runs `holo docker up base`
- **THEN** holo refuses the stack

#### Scenario: Unreadable template header

- **GIVEN** the stack `base` has `web/compose.yml`, whose first line starts with `# holo-template:` but cannot be parsed
- **WHEN** the user runs `holo docker up base`
- **THEN** holo does not refuse the stack for `web`

#### Scenario: Template service in infra

- **GIVEN** the registered stack `infra` holds `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo deploys `infra`

#### Scenario: Config and down still work

- **GIVEN** the registered stack `base` holds `dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker config base`, then `holo docker down base`
- **THEN** `config` logs a warning that names `base/dockflare` and the infra stack, and validates the stack
- **AND** `down` runs `docker compose down` for `base`

### Requirement: GHCR login only when needed

`up` SHALL need the GHCR login when a service of the resolved configuration uses an image whose name starts with `ghcr.io/` or builds an image, or when holo could not read the resolved configuration. An image set through a variable SHALL count by its resolved value. When `up` does not need the login, holo SHALL log the note `no image from ghcr.io; skipping GHCR login`, read no GHCR credentials, and run no `docker login`.

#### Scenario: No image from ghcr.io

- **GIVEN** a stack whose services use only `redis:7` and `docker.io/library/nginx:1.27`, and `GHCR_TOKEN` is set
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs `no image from ghcr.io; skipping GHCR login`
- **AND** holo runs no `docker login`

#### Scenario: Image from ghcr.io through a variable

- **GIVEN** a service with `image: ${APP_IMAGE}`, `APP_IMAGE=ghcr.io/owner/app:v1` in the stack's `.env`, and `GHCR_TOKEN` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u <user> --password-stdin`

#### Scenario: A service builds its image

- **GIVEN** a service with a `build` section and no image from `ghcr.io`, and `GHCR_TOKEN` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u <user> --password-stdin`, because the build may pull from ghcr.io

#### Scenario: Configuration cannot be read

- **GIVEN** `GHCR_TOKEN` is set
- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo runs `docker login ghcr.io -u <user> --password-stdin`

### Requirement: Convention warnings

With the resolved configuration, `holo docker config` and `up` SHALL warn about each service that breaks a convention, and never fail because of one: no `user:`; a writable non-socket bind source outside `data_dir` and the stack; a literal `environment` value, map or list, for a key that names a secret; a literal `TZ` or `user:` equal to the preference. A warning SHALL never show a value. `holo.check.<check>: "false"` SHALL turn a check off. Services from built-in templates SHALL be skipped.

#### Scenario: Service without user

- **GIVEN** a service `web` whose Compose file sets no `user:`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets no `user:`, names `user: "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"`, the form that `holo docker new --image` writes, and the label `holo.check.user: "false"`, and logs `configuration is valid`

#### Scenario: Secret written as a literal

- **GIVEN** a service `web` with `API_TOKEN: tok-s3cret` in its `environment`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets API_TOKEN to a literal value and names `holo env set API_TOKEN`, and `tok-s3cret` appears nowhere in the output

#### Scenario: Turned off with a label

- **GIVEN** a service `db` that sets no `user:` and has the label `holo.check.user: "false"`
- **WHEN** the user runs `holo docker config`
- **THEN** holo gives no `user:` warning for `db`

#### Scenario: Managed template service

- **GIVEN** the `caddy` service from the `caddy` template, whose socket proxy mounts `/var/run/docker.sock`
- **WHEN** the user runs `holo docker config infra`
- **THEN** holo gives no convention warning for `caddy` or `caddy-socket-proxy`

#### Scenario: Environment as a list

- **GIVEN** a service `web` whose `environment` is the list `["API_KEY=dummy", "TZ=Europe/London"]`, or a map that Compose merges with a `compose.local.yml` into such a list, and `timezone` set to `Europe/London`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets API_KEY to a literal value, and that it writes the host's TZ as a literal

#### Scenario: Lowercase secret key

- **GIVEN** a service `web` with `db_password: pw-s3cret` in its `environment`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets db_password to a literal value and names `holo env set DB_PASSWORD` and `${DB_PASSWORD}`

#### Scenario: Socket mount

- **GIVEN** a service `web` with a writable bind mount whose source holo reads as a Unix socket on the host, such as the Docker socket `/var/run/docker.sock`
- **WHEN** the user runs `holo docker config`
- **THEN** holo does not warn about the mount, because a socket holds no data to back up

#### Scenario: Socket that holo cannot identify

- **GIVEN** a service `web` with a writable bind mount whose source holo cannot read as a socket, because the path is missing or its metadata cannot be read
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns about the mount as for any other source outside `data_dir` and the stack

#### Scenario: Helper container mount

- **GIVEN** the service folder `web` whose `compose.yml` also defines a helper `web-db` with a writable bind mount outside `data_dir` and the stack
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns about the mount of `web-db` and names `${HOLO_DATA_DIR}/<service folder>`, not `${HOLO_DATA_DIR}/web-db`, which no backup covers

#### Scenario: Service from a repository template

- **GIVEN** `plex/compose.yml` comes from a repository template, sets no `user:`, and has no `holo.check.user` label
- **WHEN** the user runs `holo docker config media`
- **THEN** holo warns that the service plex sets no `user:`

### Requirement: Offer to commit stack changes

After `holo docker up` or `holo docker down` succeeds, holo SHALL check each git repository that holds a stack the command acted on, once per repository, ignoring `.compose.auto*.yml`. It SHALL skip the offer during a merge, cherry-pick, rebase, or detached HEAD, and resolve upstream without globbing. On a terminal it SHALL list changes and ask before committing or pushing; without one it SHALL only print the git commands. The offer SHALL never change the command's exit code.

#### Scenario: Commit and push on a terminal

- **GIVEN** the stack `media` in a git repository with a changed `media/plex/compose.yml`, a branch with an upstream, and a terminal
- **WHEN** the user runs `holo docker up media` and answers `y` twice
- **THEN** holo lists `media/plex/compose.yml`, commits it with the message `chore(media): update stack files after holo docker up`, and pushes the branch

#### Scenario: The default answer is no

- **GIVEN** a changed file in the repository of the stack and a terminal
- **WHEN** the user presses Enter at the commit question
- **THEN** holo commits nothing and exits 0

#### Scenario: Untracked env file

- **GIVEN** an untracked `media/plex/.env`, `.env.<name>`, `<name>.env`, `env.toml` or `env.toml.<name>`, and a changed `media/plex/compose.yml`
- **WHEN** the user runs `holo docker up media` on a terminal and answers no to the question about `.env` files, then yes to the commit
- **THEN** holo commits only `media/plex/compose.yml`

#### Scenario: No terminal

- **GIVEN** a changed file in the repository of the stack, and stdin that is not a terminal
- **WHEN** the user runs `holo docker up media`
- **THEN** holo asks nothing, notes the number of changed files and the git commands to commit and push them, runs no `git add` or `git commit`, and exits 0

#### Scenario: Several stacks in one repository

- **GIVEN** the stacks `apps` and `media` in one git repository, both with changes
- **WHEN** the user runs `holo docker up` on a terminal and answers yes
- **THEN** holo asks once and commits with the message `chore(stacks): update stack files after holo docker up`

#### Scenario: Only generated files changed

- **GIVEN** a repository whose only changes are `.compose.auto.yml` files
- **WHEN** the user runs `holo docker up`
- **THEN** holo says nothing about git

#### Scenario: No repository or no git

- **GIVEN** a stack folder outside any git work tree, or no `git` on `PATH`
- **WHEN** the user runs `holo docker down`
- **THEN** the output is as without this requirement

#### Scenario: Git fails

- **GIVEN** a commit hook that rejects the commit
- **WHEN** the user answers yes to the commit question
- **THEN** holo warns with git's message and exits 0

#### Scenario: Unmerged files

- **GIVEN** a repository with an unmerged file after a `git stash pop` with a conflict
- **WHEN** the user runs `holo docker up` on a terminal
- **THEN** holo notes that it skips the git offer because the repository has unmerged files, asks nothing, and leaves the index as it was

#### Scenario: Merge in progress with resolved conflicts

- **GIVEN** a stack repository has `MERGE_HEAD` present after resolving merge conflicts
- **WHEN** `holo docker up` succeeds
- **THEN** holo skips the commit offer without creating a premature merge commit

#### Scenario: Branch name contains special characters

- **GIVEN** a stack repository is on a branch named `feat/{1,2}.v1` with an upstream configured
- **WHEN** the user accepts the commit and push offer
- **THEN** holo resolves the upstream branch literally via `git config` without pattern matching

#### Scenario: Quiet run

- **GIVEN** a changed file in the repository of the stack and a terminal
- **WHEN** the user runs `holo -q docker up`
- **THEN** holo makes no git offer and runs no git command

#### Scenario: Inherited repository variables

- **GIVEN** `GIT_DIR` and `GIT_WORK_TREE` that name another repository
- **WHEN** the user runs `holo docker up` for a stack with changes
- **THEN** holo checks and names the repository that holds the stack folder

### Requirement: Service folders holo cannot check

`holo docker up` and `holo docker config` SHALL fail with exit 1 when holo cannot check an entry of the stack folder for its `compose.yml`, before any `docker compose` command and before any generated file changes. The error SHALL name the stack folder, say to make every folder in it readable for holo or move the folder out of the stack, and give the cause. `holo docker down` SHALL keep working.

#### Scenario: Service folder holo cannot enter

- **GIVEN** the stack `stack` with the services `redis` and `cloudflared`, and a folder `redis` that holo may not enter
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo fails with `cannot check the services of stack folder <root>; make every folder in it readable for holo, or move the folder out of the stack` and the cause `cannot read <root>/redis/compose.yml`, runs no `docker compose` command, and leaves `.compose.auto.yml` as it was

#### Scenario: Down with a folder holo cannot enter

- **GIVEN** the same stack
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs `docker compose … down --remove-orphans`, as for any other stack

#### Scenario: Only service folder holo cannot enter

- **GIVEN** a stack with the marker `.holo-stack`, no base `compose.yml`, and one service `redis` whose folder holo may not enter
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails with the same error, instead of noting that the stack has no services, and runs no `docker compose` command

### Requirement: Warn inside another checkout of a stack's repository

`holo docker new`, `configure`, `override`, `config`, `up` and `down` SHALL warn when the current folder is in another work tree of a registered stack's git repository, such as one made with `git worktree add`. The warning SHALL name the stack, the top folder of the current work tree, and the top folder that holo acts on. holo SHALL warn once for each such top folder, before it acts, and SHALL change neither what it acts on nor its exit code.

#### Scenario: Worktree of the stacks repository

- **GIVEN** the stack `media` registered at `/srv/stacks/media` in a git repository whose top is `/srv/stacks`, and a worktree of that repository at `/work/stacks-feature`
- **WHEN** the user runs `holo docker config media` from `/work/stacks-feature`
- **THEN** holo warns that `/work/stacks-feature` is another checkout of the repository of stack `media` and that holo acts on `/srv/stacks`, then checks `/srv/stacks/media` as without the warning, and exits with 0

#### Scenario: Inside the registered checkout

- **GIVEN** the same stack
- **WHEN** the user runs `holo docker up media` from `/srv/stacks`
- **THEN** holo prints no checkout warning

#### Scenario: No git or an unrelated repository

- **GIVEN** the same stack, and a current folder outside every git work tree, in another git repository, or on a host without `git`
- **WHEN** the user runs `holo docker down media`
- **THEN** holo prints no checkout warning

### Requirement: Link networks on up

When `.compose.auto.networks.yml` declares link networks, `holo docker up` SHALL check each `<docker_network>_link_<name>` in the same `docker network ls --format {{.Name}}` output it reads for the stack default network, and create each missing one with `docker network create --internal --label holo.managed=true --label holo.link=<name> <docker_network>_link_<name>`. `holo docker down` SHALL keep a link network while a container uses it.

#### Scenario: First deploy with a link network

- **GIVEN** stack `apps` has a service with `holo.networks: "postgres"`, `holo_apps` exists, and `holo_link_postgres` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network create --internal --label holo.managed=true --label holo.link=postgres holo_link_postgres` before `docker compose pull`
- **AND** `holo docker down apps` runs no `docker network create`

### Requirement: Network name collisions

Before writing overrides for a stack, holo SHALL require `docker_network`, `tunnel_network`, and `direct_network` to be pairwise distinct, and SHALL refuse any collision in either direction between any network derived by this stack (default, tunnel, direct, link) and any other registered stack's derived names, `<docker_network>_link_*`, bare `tunnel_network`/`direct_network`, or managed template networks.

#### Scenario: Stack name collides with another stack's tunnel network

- **GIVEN** the default `docker_network` (`holo`) and `tunnel_network` (`holo_tunnel`), and registered stacks `apps` and `tunnel_apps`
- **WHEN** the user runs `holo docker config apps` or `holo docker up tunnel_apps`
- **THEN** holo fails with an error naming `holo_tunnel_apps` and refuses to deploy

#### Scenario: Stack name collides with link network namespace

- **GIVEN** default `docker_network` (`holo`) and registered stack `link_postgres`
- **WHEN** the user runs `holo docker config link_postgres`
- **THEN** holo fails with an error naming `holo_link_postgres`

#### Scenario: Equal network prefixes refused

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo fails with an error saying `docker_network`, `tunnel_network`, and `direct_network` must be distinct

### Requirement: Attach controllers live on up

Before `docker compose up -d`, `holo docker up` SHALL list controllers with `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.Names}}\t{{.Networks}}` once per kind with targets, and run `docker network connect` for each missing target. It SHALL skip a container whose network list is empty, `host`, `none`, or starts with `container:`. After `up -d`, even a failed one unless interrupted, it SHALL repeat the connect for its own controller kinds. These failures only warn.

#### Scenario: New routed stack attaches live to running or stopped cloudflared

- **GIVEN** `dockflare-cloudflared` exists (running or restarting) with `holo.ingress.controller=tunnel` on `holo_dockflare_egress`, and stack `apps` has a service with `holo.ingress: private` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_tunnel_apps` with `--internal`, runs `docker network connect holo_tunnel_apps <cloudflared-name>` before `docker compose up -d`, and does not recreate `dockflare-cloudflared`

#### Scenario: Controller stack after a new routed stack

- **GIVEN** `infra` was last deployed by a holo that writes no controller networks, `cloudflared` in `infra` is attached to `holo_tunnel_apps`, and the user then deploys a new routed stack `media`, which attaches it to `holo_tunnel_media`
- **WHEN** the user runs `holo docker up infra`
- **THEN** `infra/.compose.auto.ingress.yml` names no network for `cloudflared`, Compose keeps the same `cloudflared` container, and holo runs no `docker network connect` for it

#### Scenario: Recreated controller

- **GIVEN** registered stacks `apps` and `media` have `holo_tunnel_apps` and `holo_tunnel_media`, and `infra`'s `cloudflared` has no container
- **WHEN** the user runs `holo docker up infra`
- **THEN** after `docker compose up -d`, holo runs `docker network connect holo_tunnel_apps <name>` and `docker network connect holo_tunnel_media <name>` for the new container

#### Scenario: Controller recreated by a failed up

- **GIVEN** `holo_tunnel_apps` exists, and `docker compose up -d` in `infra` recreates `cloudflared` and then fails on another service
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo runs `docker network connect holo_tunnel_apps <name>` for the new container and then reports the failure of `up -d`

#### Scenario: Controller already attached or host-mode skipped

- **GIVEN** controller `c1` is already on `holo_tunnel_apps` and controller `c2` uses `host` network mode
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network connect` for `c1` or `c2` and logs no warning

#### Scenario: Connect fails

- **GIVEN** `docker network connect` fails for a controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns and still starts the stack

### Requirement: Outdated managed Caddy template warning

When `holo docker up` or `holo docker config` runs on a stack containing a managed Caddy template file below version 7, holo SHALL warn that Caddy needs template version 7 (for its egress network now that direct networks are `--internal`) and suggest moving local edits to `compose.local.yml` and running `holo update --force`.

#### Scenario: Hand-edited Caddy v6 file warns

- **GIVEN** `infra/caddy/compose.yml` has a managed header for `caddy` version 6
- **WHEN** the user runs `holo docker config infra` or `holo docker up infra`
- **THEN** holo logs a warning naming Caddy version 7 and `holo update --force`

### Requirement: Controller attach targets

For each kind `<kind>`, `holo docker up` SHALL attach controllers to this stack's own ingress network of that kind when its services join it. When this stack declares a `<kind>` controller without `network_mode`, it SHALL also target each registered stack's network of that kind listed by `docker network ls --filter label=holo.managed=true --filter label=holo.ingress.network=<kind> --format {{.Name}}\t{{.Label "holo.stack"}}`. A failed listing SHALL fail `up` before `docker compose pull`.

#### Scenario: Unregistered stack's network

- **GIVEN** `infra` declares a tunnel controller, and `docker network ls` lists `holo_tunnel_apps` for registered stack `apps` and `holo_tunnel_old` for no registered stack
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo attaches controllers to `holo_tunnel_apps` only

### Requirement: Detach controllers from unregistered stacks

When the stack declares a `<kind>` controller without `network_mode`, `holo docker up` SHALL, before `docker compose up -d`, run `docker network disconnect <network> <name>` for each listed controller on a network of that listing whose `holo.stack` label names a stack that is not registered, unless that network is also one of its attach targets. It SHALL never detach a controller from any other network. A failed disconnect SHALL warn and not fail `up`.

#### Scenario: Removed stack's network

- **GIVEN** `infra` declares a tunnel controller `cf1` on `holo_dockflare_egress`, `holo_tunnel_apps` and `holo_tunnel_old`, and `old` is no longer registered
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo runs `docker network disconnect holo_tunnel_old cf1` before `docker compose up -d`, keeps the same `cf1` container, and leaves it on `holo_dockflare_egress` and `holo_tunnel_apps`

#### Scenario: Routed stack without a controller

- **GIVEN** stack `apps` has routes and declares no controller
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network disconnect`

#### Scenario: Registered stack under an earlier prefix

- **GIVEN** `infra` declares a tunnel controller `cf1` on `old_tunnel_apps`, which has the label `holo.stack=apps`, `apps` is registered, and `tunnel_network` is now `holo_tunnel`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo does not detach `cf1` from `old_tunnel_apps`

### Requirement: Controller attach and detach notes

After each successful `docker network connect` of a controller, `holo docker up` SHALL log the note `attached <kind> controller <name> to <network>`. After each successful `docker network disconnect`, it SHALL log the note `detached <kind> controller <name> from <network>`. `<name>` is the container name from the controller listing. A failed connect or disconnect SHALL log only its warning.

#### Scenario: Attach note

- **GIVEN** registered stack `apps` has `holo_tunnel_apps`, and `infra` declares tunnel controller `dockflare-cloudflared`, which is not on it
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo logs `attached tunnel controller dockflare-cloudflared to holo_tunnel_apps`

#### Scenario: Detach note

- **GIVEN** `infra` declares tunnel controller `dockflare-cloudflared` on `holo_tunnel_old`, and `old` is no longer registered
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo logs `detached tunnel controller dockflare-cloudflared from holo_tunnel_old`

### Requirement: Compose project label on stack networks

When `holo docker up` creates a stack's default network or one of its own ingress networks, it SHALL add `--label com.docker.compose.project=<project>`, where `<project>` is the project name of the resolved configuration. When `up` skipped the host checks and has no project name, it SHALL leave that label out. Link networks SHALL get no project label. holo SHALL never change the labels of an existing network.

#### Scenario: Project label on a new stack network

- **GIVEN** stack `apps` resolves to the project `apps`, and `holo_apps` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** `holo_apps` gets the label `com.docker.compose.project=apps`

#### Scenario: Link network

- **GIVEN** a service of `apps` sets `holo.networks: "postgres"`, and `holo_link_postgres` does not exist
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo creates `holo_link_postgres` without a `com.docker.compose.project` label

### Requirement: Unused network candidates

When `up` deployed a stack or `down` acted on one, and no stack failed, holo SHALL list the networks labelled `holo.managed=true` once. A candidate SHALL be a link network (`holo.link`), or the default or ingress network of an unregistered stack (`holo.stack`), whose name is exactly the one holo gives it from those labels and the network preferences, and that no registered stack uses for its own networks. A disabled stack SHALL count as registered.

#### Scenario: One listing

- **WHEN** the user runs `holo docker up apps media`
- **THEN** holo runs `docker network ls --filter label=holo.managed=true --format {{.Name}}\t{{.Label "holo.stack"}}\t{{.Label "holo.ingress.network"}}\t{{.Label "holo.link"}}` once, after both stacks are up

#### Scenario: Names holo gives

- **GIVEN** `docker_network` is `holo`, `tunnel_network` is `holo_tunnel`, `direct_network` is `holo_direct`, and `media` is not registered
- **WHEN** holo looks for candidates
- **THEN** `holo_link_postgres` with `holo.link=postgres`, `holo_media` with `holo.stack=media`, `holo_tunnel_media` with `holo.stack=media` and `holo.ingress.network=tunnel`, and `holo_direct_media` with `holo.stack=media` and `holo.ingress.network=direct` are candidates

#### Scenario: Name that holo would not give

- **GIVEN** `docker_network` is `holo`, and a network `old_link_postgres` carries `holo.managed=true` and `holo.link=postgres`
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs no `docker network rm` for `old_link_postgres`

#### Scenario: Name a registered stack uses

- **GIVEN** the unregistered stack `tunnel_apps` left `holo_tunnel_apps` with `holo.stack=tunnel_apps`, and the registered stack `apps` uses that name for its tunnel network
- **WHEN** the user runs `holo docker down apps`
- **THEN** holo runs no `docker network rm` for `holo_tunnel_apps`

#### Scenario: Registered stack is down

- **GIVEN** `apps` is registered and down, and its network `holo_apps` has no container
- **WHEN** the user runs `holo docker down apps`
- **THEN** holo runs no `docker network rm` for `holo_apps`

#### Scenario: Nothing deployed

- **GIVEN** every selected stack is disabled, or has no services
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists and removes no networks

#### Scenario: A stack fails

- **GIVEN** `holo docker up` fails for a selected stack
- **WHEN** the command ends
- **THEN** holo lists and removes no networks

### Requirement: Remove unused networks

When there is a candidate, holo SHALL acquire an exclusive non-blocking lock on `locks/networks.lock` (skipping removal if another deploy holds a shared lock), then run `docker ps -a --format {{.Networks}}` once. It SHALL remove each candidate that no container uses, in any state, with `docker network rm <network>`, and log `removing unused docker network <network>` for it. When a listing or a removal fails, holo SHALL warn and go on, and the command SHALL still succeed.

#### Scenario: Last service leaves a link

- **GIVEN** `docker_network` is `holo`, a network `holo_link_postgres` with the labels `holo.managed=true` and `holo.link=postgres`, and no container on it
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo runs `docker network rm holo_link_postgres` after the stack is up, and logs `removing unused docker network holo_link_postgres`

#### Scenario: Another stack deploy is in flight

- **GIVEN** another `holo docker up` holds a shared lock on `locks/networks.lock` while creating networks and starting containers
- **WHEN** a concurrent `holo docker down` or `holo docker up` reaches unused-network cleanup
- **THEN** holo skips unused-network removal for this run without deleting the in-flight stack's networks

#### Scenario: Link still in use

- **GIVEN** a network `holo_link_postgres` with the labels `holo.managed=true` and `holo.link=postgres`, and a stopped container on it
- **WHEN** the user runs `holo docker down apps`
- **THEN** holo runs no `docker network rm` for `holo_link_postgres`

#### Scenario: Networks of a removed stack

- **GIVEN** `media` is no longer registered, and the networks `holo_media` and `holo_tunnel_media` carry `holo.managed=true` and `holo.stack=media`, with `holo.ingress.network=tunnel` on the second
- **WHEN** the user runs `holo docker up infra`, which detaches the tunnel controller from `holo_tunnel_media`
- **THEN** holo removes both networks once no container uses them

#### Scenario: Removal fails

- **GIVEN** an unused link network that `docker network rm` refuses to remove
- **WHEN** the user runs `holo docker up apps`
- **THEN** holo warns that it could not remove the network, and exits with success

### Requirement: Per-stack deployment lock

Before writing generated files or running `docker` for stack `<name>`, `holo docker up`, `down`, and `config` SHALL take an exclusive non-blocking lock for `<name>`, and release it when that stack finishes. When another holo command holds that lock, holo SHALL fail immediately, name `<name>`, write no file, and run no `docker` command for that stack. Multi-stack commands SHALL lock one stack at a time. `holo docker ls`, `holo tui` refreshes, and backup resolution SHALL take no stack lock.

#### Scenario: Another command holds the stack lock

- **GIVEN** another process holds the exclusive lock on `<config_dir>/locks/stack-apps.lock`
- **WHEN** the user runs `holo docker up apps`, `holo docker down apps`, or `holo docker config apps`
- **THEN** holo exits with code 1 and reports `another holo command is already running on stack \`apps\`; try again when it ends`
- **AND** holo writes no generated file in `apps` and runs no `docker` command for `apps`

#### Scenario: Different stacks do not block each other

- **GIVEN** another process holds the exclusive lock on `<config_dir>/locks/stack-media.lock`
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo acquires `locks/stack-apps.lock`, validates `apps`, and exits with code 0

### Requirement: Stack lock file

The stack lock file SHALL be `locks/stack-<name>.lock` (and the network lifecycle lock `locks/networks.lock`) in the configuration file's directory. holo SHALL create `locks` with mode `0700` and each lock file with mode `0600` when missing, SHALL refuse a symbolic link at `locks` or at a lock file, and SHALL never remove the lock file. Waiting for a shared `networks.lock` SHALL remain interruptible by Ctrl-C. holo SHALL write no lock file inside the stack's directory.

#### Scenario: Lock file is private and outside the stack

- **WHEN** the user runs `holo docker config apps`
- **THEN** `<config_dir>/locks/stack-apps.lock` exists as a regular file with mode `0600`
- **AND** no lock file is created inside the `apps` stack directory

#### Scenario: Lock file is a symbolic link

- **GIVEN** `<config_dir>/locks/stack-apps.lock` is a symbolic link
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo fails without following the link and runs no `docker` command for `apps`

#### Scenario: Locks directory is a symbolic link

- **GIVEN** `<config_dir>/locks` is a symbolic link to another directory
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo fails without following the link and runs no `docker` command for `apps`

### Requirement: Missing targets of required service files

For an enabled service whose `compose.yml` or service directory itself (`<stack>/<service>`) is a link to a missing target, `holo docker up` and `holo docker config` SHALL exit with 1 and name the link before running Compose or publishing generated files. This check SHALL also run before the empty stack decision. An absent file, a disabled service, or a dangling optional `compose.local.yml` SHALL NOT trigger this refusal. It SHALL NOT block `down`.

#### Scenario: A linked service would vanish from the project

- **GIVEN** a stack with a working service and a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo reports the link, preserves the existing generated files and runs no Compose command

#### Scenario: A service directory itself is a broken link

- **GIVEN** a stack with a working service `alpha` and a broken symbolic link `beta` at the stack root
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo reports the broken link `beta`, preserves existing generated files, runs no Compose command, and exits with 1

#### Scenario: Only a broken service remains

- **GIVEN** a marked stack with only a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up`
- **THEN** holo reports the broken link and exits with 1

#### Scenario: The user disables the service

- **GIVEN** the same broken link and a `beta/.disabled` file
- **WHEN** the user runs `holo docker up`
- **THEN** holo skips the disabled service as usual

### Requirement: Literal bind paths in convention warnings

When checking writable bind mounts in `holo docker config` and `up`, holo SHALL read each doubled dollar sign in the resolved source as one dollar sign for folder comparisons, socket detection and displayed paths.

#### Scenario: The data folder contains a dollar sign

- **GIVEN** the data folder is `/srv/da$ta` and Compose reports `/srv/da$$ta/web`
- **WHEN** holo checks the mount
- **THEN** holo gives no warning about the mount being outside the data folder

#### Scenario: A mount outside the stack and data folder

- **GIVEN** Compose reports a writable bind source `/other/a$$b` that is not a socket
- **WHEN** holo warns that backup does not cover the mount
- **THEN** the warning names `/other/a$b`

### Requirement: Validate holo.btrfs.nocow on config and up

During `holo docker config` and before bind-mount preparation on `holo docker up`, holo SHALL validate every service's `holo.btrfs.nocow` label regardless of filesystem type. Invalid syntax SHALL fail the command before any directory creation or Docker change without echoing the raw value. Valid paths that do not map to a writable bind mount strictly inside `data_dir` (including shadowed mounts) SHALL warn and be skipped. `holo docker config` SHALL NOT create directories or change inode flags.

#### Scenario: Invalid holo.btrfs.nocow fails config and up before bind mounts

- **GIVEN** a service sets `holo.btrfs.nocow` to a relative path `db/data`
- **WHEN** the user runs `holo docker config` or `holo docker up`
- **THEN** holo fails with an error naming the service and line 1 without echoing `db/data`
- **AND** holo creates no bind-mount or `nodatacow` directories and runs no `docker compose pull` or `up -d`

#### Scenario: Config does not create nodatacow directories

- **GIVEN** `data_dir` is on btrfs and a service declares `holo.btrfs.nocow: /config/db` under bind `/opt/app/config` → `/config`
- **WHEN** the user runs `holo docker config`
- **THEN** holo logs `configuration is valid` and does not create `/opt/app/config/db`

### Requirement: Prepare btrfs nodatacow directories on up

After bind mounts on `up`, holo SHALL check each resolved `holo.btrfs.nocow` target via `fstatfs` on its deepest existing ancestor (skipped if host checks are skipped). Non-btrfs targets SHALL skip quietly without warnings or nested dirs. On btrfs, holo SHALL create missing targets (`0750`, no symlinks below bind source), set `+C` on targets and subdirs (clearing `COMPR`/`NOCOMP` first, never flagging parents), and log counts. Per-target filesystem errors SHALL warn without failing `up`.

#### Scenario: Fresh deploy on btrfs creates directory and sets +C

- **GIVEN** `data_dir` `/opt` is on btrfs and service `plex` binds `/opt/plex/config` → `/config` with `holo.btrfs.nocow: /config/Library/Databases`
- **WHEN** the user runs `holo docker up` before `plex` has started
- **THEN** holo creates `/opt/plex/config/Library/Databases` with mode `0750` and sets `+C` on `Databases` before `docker compose … up -d`
- **AND** `/opt/plex/config/Library` does not receive `+C`

#### Scenario: Non-btrfs target or submount is a clean no-op

- **GIVEN** `data_dir` `/opt` is on ext4, OR `/opt` is on btrfs with an ext4 mount at `/opt/plex/config`
- **WHEN** the user runs `holo docker up` for `plex` with `holo.btrfs.nocow: /config/Library/Databases`
- **THEN** holo does not create `/opt/plex/config/Library/Databases`, logs no `nodatacow` warning or error, and deploys normally

#### Scenario: Per-target filesystem errors warn without failing up

- **GIVEN** a btrfs target traverses a symlink below its bind source, lives on a read-only or zoned filesystem, or is owned by another user (`EPERM`/`EACCES`)
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs a warning explaining the issue without aborting `up`, and continues deploying

### Requirement: Warn about existing Copy-on-Write or unreadable files on up

On btrfs `up`, holo SHALL scan regular files inside each prepared target (capped at 10,000 entries) without modifying files. For files lacking `+C`, holo SHALL warn with service, path, count, apparent size, and `holo system btrfs nocow <service>`. For unreadable foreign-owned folders or capped scans, holo SHALL report them as not checked rather than missing `+C`, suggesting `--dry-run`.

#### Scenario: Existing Copy-on-Write files trigger a warning without modification

- **GIVEN** `data_dir` `/opt` is on btrfs and `/opt/plex/config/Library/Databases` holds 2 regular files without `+C`
- **WHEN** the user runs `holo docker up`
- **THEN** holo sets `+C` on `Databases`, leaves the files untouched, warns that 2 existing files lack `+C` with their size and `holo system btrfs nocow`, and completes `up`

#### Scenario: Foreign-owned unreadable directory is reported as not checked

- **GIVEN** `/opt/db/pgdata` on btrfs has mode `0700` owned by UID 999
- **WHEN** an unprivileged user runs `holo docker up`
- **THEN** holo warns that `/opt/db/pgdata` could not be checked due to permissions (not that it lacks `+C`) and suggests `holo system btrfs nocow <service> --dry-run`
