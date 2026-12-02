## Purpose

Lets two or more holo setups, owned by different users, share one Docker host. One setup must not stop, remove, publish or overwrite the containers, routes, records, backup helpers, backup runs or app data of another.

## ADDED Requirements

### Requirement: Names from the namespace

When `namespace` is set, holo SHALL pass `-p <namespace>-<folder project>` right after `compose` to every `docker compose` command for a stack. `<folder project>` is the name that Compose derives from the stack folder. holo SHALL add the label `holo.namespace: <namespace>` to each service in `.compose.auto.labels.yml`. When `namespace` is unset, holo SHALL pass no `-p` and write no `holo.namespace` label.

#### Scenario: Stack in a namespace

- **GIVEN** `namespace` is `bob`, and the stack folder `media` holds the service `plex`
- **WHEN** the user runs `holo docker up media`
- **THEN** every `docker compose` command starts with `docker compose -p bob-media`
- **AND** `.compose.auto.labels.yml` gives `plex` the label `holo.namespace: "bob"`

#### Scenario: No namespace

- **GIVEN** `namespace` is unset
- **WHEN** the user runs `holo docker up media`
- **THEN** holo runs the same commands and writes the same files as before this capability existed

### Requirement: Defaults from the namespace

When `namespace` is set and the key itself is not set, `docker_network` SHALL default to `<namespace>_holo`, `tunnel_network` to `<namespace>_holo_tunnel`, and `direct_network` to `<namespace>_holo_direct`. A value from the config file or the environment SHALL win. `holo config list` SHALL show a derived value with the source `default`.

#### Scenario: Derived defaults

- **GIVEN** `namespace` is `bob`, and no other key is set
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_NAMESPACE=bob`, `HOLO_DOCKER_NETWORK=bob_holo`, `HOLO_TUNNEL_NETWORK=bob_holo_tunnel` and `HOLO_DIRECT_NETWORK=bob_holo_direct`

#### Scenario: Explicit value wins

- **GIVEN** `namespace` is `bob`, and `docker_network` is set to `apps`
- **WHEN** the user runs `holo config get docker_network`
- **THEN** stdout is `apps`

### Requirement: Project names set by hand

When `namespace` is set, holo SHALL refuse a stack whose `compose.yml` in the stack folder has a top-level `name:`, or whose `.env` sets `COMPOSE_PROJECT_NAME`. It SHALL refuse before it runs any `docker` command for that stack. The error SHALL name the setting and say to remove it, because the namespace sets the project name.

#### Scenario: Name in compose.yml

- **GIVEN** `namespace` is `bob`, and the stack's `compose.yml` starts with `name: media`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that names `name:` and the namespace, and runs no `docker compose` command for the stack

#### Scenario: Name in .env without a namespace

- **GIVEN** `namespace` is unset, and the stack's `.env` sets `COMPOSE_PROJECT_NAME=media`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo deploys the stack as before

### Requirement: Infra only without a namespace

When `namespace` is set, holo SHALL refuse `holo docker new` with an infra template, the registration of the stack `infra`, and `holo docker up infra`. The error SHALL say that on a shared host the setup without a namespace runs the infra stack.

#### Scenario: Infra template in a namespace

- **GIVEN** `namespace` is `bob`
- **WHEN** the user runs `holo docker new dockflare`
- **THEN** holo fails with an error that the setup without a namespace runs the infra stack, and creates no file

### Requirement: Setup check

Before `up` changes Docker, holo SHALL list the containers labelled `holo.managed=true` with their project, one-off, `holo.namespace` and folder labels, with the `docker compose` environment. holo SHALL fail before any further Docker command for the stack when a container's folder lies outside every registered stack and its namespace equals this setup's. A missing namespace on both sides counts as equal.

#### Scenario: Two setups without a namespace

- **GIVEN** `namespace` is unset, and a container labelled `holo.managed=true` has the folder label `/home/alice/holo/apps`, which no registered stack holds, and no `holo.namespace` label
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that names `/home/alice/holo/apps` and `holo config set namespace <name>`
- **AND** holo runs no `docker network`, `pull` or `up -d` command

#### Scenario: Other setup has a namespace

- **GIVEN** `namespace` is unset, and the only container from another folder has the label `holo.namespace=bob`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo deploys the stack

#### Scenario: Containers of registered stacks

- **GIVEN** every listed container has the folder label of a registered stack, of a folder inside one, or of one through a link
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys the stack

#### Scenario: Folder gone or unreadable

- **GIVEN** one listed container has the folder label of a folder that no longer exists, and another one has no folder label
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys the stack
- **AND** when a container has the label of a folder that holo may not read and the same namespace, holo fails, as for any other folder

#### Scenario: Stack unregistered while it runs

- **GIVEN** the user ran `holo stack rm apps` while the containers of `apps` still run, and the folder still exists
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that also says how to stop that project with `docker compose -p <project> down`

#### Scenario: Listing fails

- **WHEN** this `docker ps` fails during `up`
- **THEN** holo fails, and runs no `docker compose … up -d`

### Requirement: Old project of a stack

When `namespace` is set, `up` SHALL refuse a stack when a listed container is not a one-off, its folder label resolves to the stack folder, and its project is not the stack's project. holo SHALL fail before any further Docker command for the stack. The error SHALL name the old project, and say to unset the namespace, run `holo docker down`, set it again, move the app data and named volumes, and run `holo docker up`.

#### Scenario: Namespace set on a running stack

- **GIVEN** the stack `media` runs as the project `media`, and the user then runs `holo config set namespace bob`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that names the project `media` and the migration steps, and runs no `docker compose … up -d`

#### Scenario: One-off container

- **GIVEN** `namespace` is `bob`, and the only container of the stack folder from another project is a one-off of `docker compose run`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo deploys the stack

### Requirement: Routes need this setup's controller

When `namespace` is set and a stack wires tunnel or direct routes, holo SHALL run `docker ps --filter label=holo.ingress.controller=<kind> --filter status=running --format {{.Networks}}` for each kind, unless the stack defines a controller of that kind. When no listed container is on this setup's network of that kind, compared by exact name, holo SHALL fail before it writes the ingress file or changes Docker, and name the services.

#### Scenario: Only another setup's Dockflare runs

- **GIVEN** `namespace` is `bob`, the service `web` gets a public route, and the only running tunnel controller is on the network `holo_tunnel`
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails with an error that names `web` and says that no tunnel controller runs on `bob_holo_tunnel`
- **AND** holo writes no `.compose.auto.ingress.yml` and runs no `docker compose … up -d`

#### Scenario: Own controller

- **GIVEN** `namespace` is `bob`, the service `web` gets a public route, and a running tunnel controller is on `bob_holo_tunnel`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys the stack with the route

#### Scenario: Setup without a namespace

- **GIVEN** `namespace` is unset, and no tunnel controller runs
- **WHEN** the user runs `holo docker up` with a public route
- **THEN** holo runs no controller check before `up -d`, deploys the stack, and warns after it, as before

### Requirement: Access stops only the stack's own containers

Before `holo docker access` stops a service, holo SHALL run the project folder check of `holo docker down`. When it fails, holo SHALL stop no container.

#### Scenario: Project of another folder

- **GIVEN** a container of the stack's project has the folder label of another folder
- **WHEN** `holo docker access` would stop the service
- **THEN** holo fails with the error of the project folder check, and runs no `docker stop`

### Requirement: TUI shows this setup only

When `namespace` is set, the overview SHALL show only containers labelled `holo.namespace=<namespace>`. When it is unset, the overview SHALL leave out containers that carry a `holo.namespace` label.

#### Scenario: Same stack name in two setups

- **GIVEN** `namespace` is unset, the stack `media` is registered, and a container with `holo.stack=media` and `holo.namespace=bob` runs
- **WHEN** the user opens `holo tui`
- **THEN** the overview of `media` does not show that container

### Requirement: Own data folder in a namespace

When `namespace` is set and `data_dir` comes from its default, `holo docker up`, `holo backup create` and `holo restore` SHALL fail before they change anything. The error SHALL name `holo config set data_dir <folder>` and say to choose a folder outside the other setup's data folder.

#### Scenario: Namespace without a data folder

- **GIVEN** `namespace` is `bob`, and `data_dir` is not set
- **WHEN** the user runs `holo docker up`, `holo backup create` or `holo restore latest`
- **THEN** holo fails with an error that names `holo config set data_dir`, and runs no `docker` command that changes anything

#### Scenario: Namespace with a data folder

- **GIVEN** `namespace` is `bob`, and `data_dir` is set to `/srv/bob`
- **WHEN** the user runs `holo docker up`
- **THEN** holo checks nothing more about `data_dir`, and bind-mount sources go under `/srv/bob`
