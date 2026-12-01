## MODIFIED Requirements

### Requirement: One folder for each Compose project

Before `up` and `down` change Docker, holo SHALL list the containers of the stack's Compose project and their folder labels, with the environment of `docker compose`. When a label names a folder outside the stack folder, or one holo can't read, holo SHALL fail for the stack, name the project and that folder, say how to fix it, and run no further `docker` command for the stack. A missing label or a folder that no longer exists SHALL not count. A failed listing SHALL fail the command.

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

