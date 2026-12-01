## ADDED Requirements

### Requirement: One folder for each Compose project

Before `up` and `down` change anything, holo SHALL list the containers of the stack's Compose project and their folder labels, with the environment of `docker compose`. When a label names a folder outside the stack folder, or one holo can't read, holo SHALL fail for the stack, name the project and that folder, say how to fix it, and run no further `docker` command for the stack. A missing label or a folder that no longer exists SHALL not count. A failed listing SHALL fail the command.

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

#### Scenario: Folder that holo can't read

- **GIVEN** a container of the project has the label of a folder inside another user's home folder, which holo may not read
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails, as for any other folder

#### Scenario: The stack's own containers

- **GIVEN** each container of the project has the label of the stack folder, of a folder inside it, or of the stack folder through a link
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

#### Scenario: Configuration cannot be read on down

- **WHEN** `docker compose … config --format json` fails during `down`
- **THEN** holo warns that it can't check the project's folders, runs no `docker ps`, and still runs `docker compose … down --remove-orphans`

## MODIFIED Requirements

### Requirement: Deploy with up

`holo docker up` SHALL generate the Compose files, prepare the host (project folder check, default network check and bind-mount paths), create the network when it is missing, log in to GHCR, pull, start the containers, and remove replaced images, in that order. It SHALL stop at the first failure of these steps but the last. The Docker socket GID check that runs before them SHALL never stop `up`. holo SHALL log an `info` line for each step and `stack is up` at the end.

#### Scenario: Deploy without a GHCR token

- **GIVEN** a stack with enabled services and no containers yet, no `GHCR_TOKEN`, no `docker_gid`, and no `holo` network, whose resolved configuration names the project `stack`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs, in this order:
  1. `docker context inspect --format {{.Endpoints.docker.Host}}`
  2. `docker compose -f compose.auto.yml --profile * config --services`
  3. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  4. `docker ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label "com.docker.compose.project.working_dir"}}`
  5. `docker network ls --format {{.Name}}`
  6. `docker network create --label holo.managed=true holo`
  7. `docker compose -f compose.auto.yml -f compose.auto.labels.yml pull`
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

When `up` cannot read the resolved configuration, or it names no project, holo SHALL warn, skip the project folder check, the network check, the bind-mount paths, the DNS records, and the removal of replaced images, and continue with the network. A base file with default network settings, or a bind-mount path that holo cannot create, SHALL still stop `up`.

#### Scenario: Configuration cannot be read

- **WHEN** `docker compose config --format json` fails during `up`
- **THEN** holo warns that it skips the host checks, runs no `docker ps` for the project, sends no Cloudflare request, still creates the network, pulls, and starts the stack, and runs no `docker image rm`

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, read the resolved configuration with `docker compose … config --format json` for the project folder check, then run `docker compose … down --remove-orphans`. When it manages DNS records, it SHALL first run `docker compose … --profile * config --format json`, and write no ingress file. It SHALL keep the `docker_network` network, because other stacks and containers may use it.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network` command

#### Scenario: Down without DNS records

- **GIVEN** `public_ip` is not set
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs one `docker compose … config --format json`, without `--profile *`, and the `docker ps` of the project folder check before `docker compose … down`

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
