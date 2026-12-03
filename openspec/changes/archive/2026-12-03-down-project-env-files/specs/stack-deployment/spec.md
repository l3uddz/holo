## MODIFIED Requirements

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
