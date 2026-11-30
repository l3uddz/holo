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
  7. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  8. `docker compose -f compose.auto.yml -f compose.auto.labels.yml up -d --remove-orphans`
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

Right before `up -d`, holo SHALL note the image ID and reference of each service container (not one-off) of the stack's Compose project, as the resolved configuration names it. After `up -d` it SHALL note the image IDs of all the project's containers, one-offs included. If a noted container's directory is not the stack's, its Compose files are not holo's own (see the scenarios), or the listing is incomplete, holo SHALL warn and remove no image.

#### Scenario: Containers listed

- **GIVEN** the resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** right before `docker compose … up -d`, holo runs `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`, then `docker container inspect` with the IDs it printed

#### Scenario: Docker host from holo env

- **GIVEN** `holo env` stores `DOCKER_HOST`
- **WHEN** the user runs `holo docker up`
- **THEN** every `docker ps`, `docker container inspect`, `docker image inspect` and `docker image rm` of this step gets the same `DOCKER_HOST` as `docker compose`

#### Scenario: Other Compose file in the stack's directory

- **GIVEN** a container of the project `stack` was made in the stack's directory with `docker compose -f other.yml`, or with `-f compose.auto.yml -f tools.yml`, so its label `com.docker.compose.project.config_files` lists a file other than the stack's `compose.yml`, `compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml`, or lacks `compose.auto.yml`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, runs no `docker image rm`, and `up` succeeds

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

### Requirement: Same daemon as Compose

Every command of the image step SHALL get the same environment as `docker compose`. When the raw text of the stack's `.env` mentions `DOCKER_HOST`, `DOCKER_CONTEXT` or `COMPOSE_ENV_FILES`, or that environment sets `COMPOSE_ENV_FILES`, Compose may choose a daemon that holo's own commands do not see, so holo SHALL list no containers for images, remove no image, and log at `info` that it keeps the replaced images.

#### Scenario: Daemon chosen by the stack's files

- **GIVEN** the stack's `.env` has a line that mentions `DOCKER_HOST`, in any syntax that Compose accepts, such as `DOCKER_HOST: tcp://192.0.2.10:2376`
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists no containers for images, removes no image, and logs that it keeps the replaced images

#### Scenario: Other env files

- **GIVEN** `holo env` stores `COMPOSE_ENV_FILES`
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image, and logs that it keeps the replaced images

### Requirement: Which replaced images holo removes

A candidate SHALL be an image ID noted before `up -d` and not after. holo SHALL remove it only when it has no tag, or has one tag and the plain tag a service container of the stack used it by still resolves to its ID. Only a plain tag gives that ownership; an image ID, an ID prefix of any length or a digest reference gives none. A digest reference among its tags, or any other tag, SHALL keep it. holo SHALL never remove another image, nor run `docker image prune`.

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

- **GIVEN** the host has images that no service container of the stack used before `up -d`, such as the image of a running `nginx:1` container of another stack
- **WHEN** the user runs `holo docker up`
- **THEN** holo may resolve their references read-only with `docker image inspect`, but runs `docker image rm` only with the IDs of candidates it chose, and never runs `docker image prune`

#### Scenario: Down removes no image

- **WHEN** the user runs `holo docker down`
- **THEN** holo runs no `docker image rm` and no `docker image prune`

### Requirement: Other containers keep their images

When there are images to remove, holo SHALL list and inspect all the host's containers once, after `up -d`, with the same validation as the stack's listing. When that listing shows a mount of type `image`, or is incomplete, holo SHALL remove no image. holo SHALL keep each candidate that the image reference of any listed container resolves to. When resolving a reference fails, or prints no valid ID, holo SHALL remove no image.

#### Scenario: Image mount on the host

- **GIVEN** the listing of all the host's containers, taken after `up -d`, shows a mount of type `image`, or the host's containers cannot all be listed and inspected
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image and logs at `info` that it keeps the replaced images

#### Scenario: A reference cannot be resolved

- **GIVEN** `docker image inspect --format {{.Id}}` fails for the reference of a container on the host
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image, logs at `info` that it keeps the replaced images, and `up` succeeds

#### Scenario: Another stack's reference

- **GIVEN** a container of another stack runs `sha256:3333…` and was made from `example/local:old`, and a rebuild has since moved `example/local:old` to the candidate `sha256:4444…`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps `sha256:4444…`, because that container's reference resolves to it

### Requirement: Declared services keep their images

When there are candidates, holo SHALL read the configuration with every profile (`docker compose … --profile * config --format json`) and keep each candidate that any image reference anywhere in it resolves to: every `image` value, every `source` beside `type: image`, and every `docker-image://` value, in services, `pre_start` steps, jobs or elsewhere. If it declares any `build`, holo SHALL keep every candidate that has a tag. If the read or a lookup fails, holo SHALL remove no image.

#### Scenario: Service scaled to zero

- **GIVEN** the service `worker` uses `local/worker:1` with `pull_policy: never`, and its `deploy.replicas` changed to `0`, so `up -d` removed its only container
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/worker:1`, and scaling `worker` back to one later finds it

#### Scenario: Image mount of a service without containers

- **GIVEN** the removed service `assets` used `local/assets:1`, and the service `worker`, scaled to zero, declares a volume of `type: image` with `source: local/assets:1`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/assets:1`, and scaling `worker` up later finds it

#### Scenario: Service in an inactive profile

- **GIVEN** the service `worker` is in the profile `maintenance`, which is not active, has no container, and mounts `local/assets:1` as a volume of `type: image`, and the removed service `assets` used that image
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/assets:1`

#### Scenario: Build in the stack

- **GIVEN** the service `worker`, in an inactive profile, has `build` with `dockerfile_inline: "FROM local/assets:1"`, and the removed service `assets` used `local/assets:1`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/assets:1`, because a stack that declares a build keeps every candidate that still has a tag
- **AND** holo still removes a candidate without a tag

#### Scenario: Old tag cannot be resolved

- **GIVEN** two candidates, and resolving the old tag of one of them fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes neither, and `up` succeeds

#### Scenario: Init container and job

- **GIVEN** the removed service `assets` used `local/init:1`, which a service's `pre_start` step, or a top-level job, still names as its `image`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the image of `local/init:1`

#### Scenario: Configuration with every profile cannot be read

- **GIVEN** there are candidates, and `docker compose … --profile * config --format json` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image, logs at `info` that it keeps the replaced images, and `up` succeeds

#### Scenario: Declared image cannot be resolved

- **GIVEN** `docker image inspect --format {{.Id}}` fails for the `image` of a declared service
- **WHEN** the user runs `holo docker up`
- **THEN** holo removes no image, logs at `info` that it keeps the replaced images, and `up` succeeds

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
