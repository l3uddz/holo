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
  7. `docker ps -a -q --filter label=com.docker.compose.project=stack`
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

**Reason**: Its only scenario was the output of `docker image prune`, which `up` no longer runs. The rule itself moves unchanged to "Docker output stays off stdout", with a scenario about `docker compose pull`.

**Migration**: None. holo still sends `docker` output to stderr.

## ADDED Requirements

### Requirement: Docker output stays off stdout

holo SHALL send the output of the `docker` commands it runs to deploy, stop or check a stack to stderr, so that stdout holds only command results.

#### Scenario: Pull output

- **GIVEN** `docker compose pull` prints `Pulled`
- **WHEN** the user runs `holo docker up`
- **THEN** the line appears on stderr, and stdout stays empty


### Requirement: Remove the images the stack replaced

Right before `docker compose up -d`, `up` SHALL list the containers of the stack's Compose project, as the resolved configuration names it, and note the image of each. After `up -d` it SHALL list them again. For each image it noted before that none of these containers uses after, holo SHALL run `docker image rm <image ID>` without force, and log `removed image <name> (<short ID>)` at `info`. holo SHALL never remove any other image.

#### Scenario: An update replaced an image

- **GIVEN** before `up -d` the stack's container `app` uses the image `sha256:1111…` of `example/app:1`, and after `up -d` it uses `sha256:2222…`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker container inspect --format {{.Image}} {{.Config.Image}}` with the container IDs before and after `up -d`
- **AND** holo runs `docker image rm sha256:1111…` and logs `removed image example/app:1 (111111111111)`
- **AND** holo runs no `docker image rm` for `sha256:2222…`

#### Scenario: Images outside the stack

- **GIVEN** the host has images that none of the stack's containers used before `up -d`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no command that names these images, and never runs `docker image prune`

#### Scenario: Docker refuses the removal

- **GIVEN** `docker image rm` fails, for example because another container still uses the image
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs at `debug` that it kept the image, and `up` succeeds

#### Scenario: First deploy

- **GIVEN** the stack has no containers before `up -d`
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the containers once, before `up -d`, and runs no `docker container inspect` and no `docker image rm`

#### Scenario: The containers cannot be listed

- **GIVEN** `docker ps` or `docker container inspect` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it does not remove replaced images, runs no `docker image rm`, and `up` succeeds

#### Scenario: Down removes no image

- **WHEN** the user runs `holo docker down`
- **THEN** holo runs no `docker image rm` and no `docker image prune`
