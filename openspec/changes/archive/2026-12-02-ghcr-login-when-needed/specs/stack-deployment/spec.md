## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR when the stack needs it, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services and no containers yet, a service image from `ghcr.io`, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f .compose.auto.next.yml --profile * config --services`
  3. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker network ls --format {{.Name}}`
  6. `docker network create --label holo.managed=true holo`
  7. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml pull`
  8. `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=stack`
  9. `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans`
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

## ADDED Requirements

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
