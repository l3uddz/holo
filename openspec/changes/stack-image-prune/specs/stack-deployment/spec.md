## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services and no containers yet, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f compose.auto.yml --profile * config --services`
  3. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  4. `docker network ls --format {{.Name}}`
  5. `docker network create --label holo.managed=true holo`
  6. `docker compose -f compose.auto.yml -f compose.auto.labels.yml pull`
  7. `docker context inspect --format {{.Endpoints.docker.Host}}`, which prints `unix:///var/run/docker.sock`
  8. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  9. `docker compose -f compose.auto.yml -f compose.auto.labels.yml up -d --remove-orphans`
- **AND** holo logs `GHCR_TOKEN not set; skipping GHCR login`
- **AND** holo never runs `docker image prune`
- **AND** a second `holo docker up` does not create the network again

#### Scenario: A step fails

- **WHEN** `docker compose pull` fails
- **THEN** holo stops, runs no later step, and exits with a failure code

#### Scenario: Deploy with DNS records

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose … --profile * config --format json` after the `docker network` commands
- **AND** holo creates the record before `docker compose … pull`

### Requirement: Host checks are optional on up

When `up` cannot read the resolved configuration, holo SHALL warn, skip the network check, the bind-mount paths, the DNS records, and the removal of replaced images, and continue with the network. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

#### Scenario: Configuration cannot be read

- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo warns that it skips the host checks, sends no Cloudflare request, still creates the network, pulls, and starts the stack, and runs no `docker image rm`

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
- **THEN** holo runs no `docker context inspect` to find the GID, so its only `docker context inspect` is the one right before it lists the stack's containers for the image step, and `docker` runs with `HOLO_DOCKER_GID=1001`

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
- **WHEN** the user runs `holo docker config --all`
- **THEN** holo runs `docker context inspect` once for each stack

## REMOVED Requirements

### Requirement: Docker output on stderr

**Reason**: Its only scenario was the output of `docker image prune`, which `up` no longer runs, and OpenSpec keeps every scenario of a modified requirement. "Docker output stays off stdout" replaces it, and also states that holo prints nothing of the `docker` commands whose output it reads.

**Migration**: None. holo still sends the output of the `docker` commands it shows to stderr.

## ADDED Requirements

### Requirement: Docker output stays off stdout

holo SHALL send the output of the `docker` commands whose output it shows, such as `pull` and `up -d`, to stderr. It SHALL print nothing of the `docker` commands whose output it reads, such as `config`, `ps`, `inspect` and `image rm`, and SHALL discard their stderr. Stdout SHALL hold only command results.

#### Scenario: Pull output

- **GIVEN** `docker compose pull` prints `Pulled`
- **WHEN** the user runs `holo docker up`
- **THEN** the line appears on stderr, and stdout stays empty

#### Scenario: Removal output

- **GIVEN** `docker image rm` prints `Deleted: sha256:1111…`
- **WHEN** the user runs `holo docker up`
- **THEN** that line appears on neither stdout nor stderr

### Requirement: The stack's images around up -d

Right before `docker compose up -d`, `up` SHALL note the image ID and image reference of each service container of the stack's Compose project, as the resolved configuration names it, leaving out one-off containers. After `up -d` it SHALL note the image IDs of all containers of the project, one-off containers included. When a noted container's directory is not the stack's, or the listing is incomplete, holo SHALL warn and remove no image.

#### Scenario: Containers listed

- **GIVEN** the resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** right before `docker compose … up -d`, holo runs `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`, then `docker container inspect` with the IDs it printed

#### Scenario: Docker host from holo env

- **GIVEN** `holo env` stores `DOCKER_HOST`
- **WHEN** the user runs `holo docker up`
- **THEN** every `docker ps`, `docker container inspect`, `docker image inspect` and `docker image rm` of this step gets the same `DOCKER_HOST` as `docker compose`

#### Scenario: Project of another directory

- **GIVEN** a container of the project `stack` has the label `com.docker.compose.project.working_dir` of another directory, or none, or one that no longer resolves
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, runs no `docker image rm`, and `up` succeeds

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

### Requirement: Only on a local daemon

Right before the first list, holo SHALL run `docker context inspect --format {{.Endpoints.docker.Host}}` with the same environment as `docker compose`, and go on only when it prints a `unix://` endpoint and neither the stack's `.env` text nor that environment mentions `DOCKER_HOST`, `DOCKER_CONTEXT` or `COMPOSE_ENV_FILES`. Otherwise it SHALL log at `info` that it keeps the replaced images. Every later command of the step SHALL run with `DOCKER_HOST` set to that endpoint.

#### Scenario: Remote daemon

- **GIVEN** `holo env` stores `DOCKER_HOST=tcp://192.0.2.10:2376`
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image, and logs that it keeps the replaced images

#### Scenario: Daemon chosen by the stack's files

- **GIVEN** the stack's `.env` has a line that mentions `DOCKER_HOST`, `DOCKER_CONTEXT` or `COMPOSE_ENV_FILES`, in any syntax that Compose accepts, such as `DOCKER_HOST: tcp://192.0.2.10:2376`
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists no containers for images, removes no image, and logs that it keeps the replaced images

#### Scenario: Endpoint pinned

- **GIVEN** the endpoint check printed `unix:///var/run/docker.sock`
- **WHEN** holo runs the later `docker ps`, `docker container inspect`, `docker image inspect` and `docker image rm` of the step
- **THEN** each runs with `DOCKER_HOST=unix:///var/run/docker.sock`

### Requirement: Which replaced images holo removes

A candidate SHALL be an image ID noted before `up -d` and not after. holo SHALL remove it only when it has no tag, or has one tag and the plain tag a service container of the stack used it by still resolves to its ID. A digest reference among its tags, any other tag, or an image ID or ID prefix used as the reference SHALL keep it. Right before each removal, holo SHALL check the tags again. holo SHALL never remove another image, nor run `docker image prune`.

#### Scenario: Update by pull

- **GIVEN** before `up -d` the container `app` uses `sha256:1111…` of `example/app:1`, after `up -d` it uses `sha256:2222…`, and `sha256:1111…` has no tag left
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes `sha256:1111…`, and not `sha256:2222…`

#### Scenario: New tag in the Compose file

- **GIVEN** the Compose file changed `docker.io/example/app:1` to `example/app:2`, and the old image's only tag is `example/app:1`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker image inspect --format {{.Id}}` with that reference, which prints the old image's ID, and removes the old image, whether it was pulled or built on this host
- **AND** the debug log shows that command with the reference masked

#### Scenario: The old tag names another image

- **GIVEN** the old image has one tag, and the reference the container used resolves to another image ID, or to none
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image

#### Scenario: Image used by its ID

- **GIVEN** the service used `image: 0123456789ab`, a prefix of the old image's ID, and the old image has the tag `example/app:rollback`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image

#### Scenario: Tag added before the removal

- **GIVEN** the old image had no tag when holo chose it, and has the tag `example/app:rollback` when holo checks it again right before the removal
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image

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
- **THEN** holo runs no `docker image inspect` and no `docker image rm` that names them, and never runs `docker image prune`

#### Scenario: Down removes no image

- **WHEN** the user runs `holo docker down`
- **THEN** holo runs no `docker image rm` and no `docker image prune`

### Requirement: Image mounts keep every image

When there are images to remove, holo SHALL list and inspect all the host's containers once, after `up -d`, with the same validation as the stack's listing. When that listing shows a mount of type `image`, or is incomplete, holo SHALL remove no image. A mount that appears after this listing is not covered.

#### Scenario: Image mount on the host

- **GIVEN** the listing of all the host's containers, taken after `up -d`, shows a mount of type `image`, or the host's containers cannot all be listed and inspected
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image and logs at `info` that it keeps the replaced images

### Requirement: How holo removes an image

holo SHALL remove each chosen image with `docker image rm --no-prune <image ID>`, without force, so that Docker keeps the image's parent images and refuses an image that a container uses. On success it SHALL log `removed image <short ID>` at `info`, with the first 12 hex characters of the ID and never the image reference. A failed removal SHALL log at `debug` that holo could not confirm it, and SHALL never fail `up`.

#### Scenario: Removed

- **GIVEN** holo chose `sha256:1111…`
- **WHEN** `docker image rm --no-prune sha256:1111…` succeeds
- **THEN** holo logs `removed image 111111111111`

#### Scenario: Docker refuses the removal

- **GIVEN** `docker image rm` fails, for example because another container still uses the image
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs at `debug` that it could not confirm the removal, and `up` succeeds
