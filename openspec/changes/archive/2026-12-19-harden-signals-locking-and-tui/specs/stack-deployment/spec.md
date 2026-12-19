# Spec Delta

## MODIFIED Requirements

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
