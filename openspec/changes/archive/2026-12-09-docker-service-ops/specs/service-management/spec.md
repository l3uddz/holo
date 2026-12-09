## MODIFIED Requirements

### Requirement: Service names on the command line

`enable`, `disable`, `override`, `logs`, `restart`, and `exec` SHALL take a service address: `<name>` or `<stack>/<name>`. holo SHALL look in the named registered stack, or in every one. Any other form SHALL fail with the two accepted forms. An unknown stack SHALL fail with the registered names, several matches with their full ids, and an unknown service with a pointer to `holo docker ls` and each stack that holo could not read.

#### Scenario: Service in another stack

- **GIVEN** the stacks `base` and `media` are registered, and `media` has `plex`
- **WHEN** the user runs `holo docker disable plex` in any folder
- **THEN** holo disables `plex` in `media`

#### Scenario: Ambiguous name

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `base/web, media/web`

#### Scenario: Full id

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable media/web`
- **THEN** holo enables `web` in `media`

#### Scenario: Unknown stack

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker enable nosuch/plex`
- **THEN** holo fails with an error that no stack is named `nosuch`, lists `base, media`, and changes nothing

#### Scenario: Service behind a missing stack

- **GIVEN** the stacks `base` and `media` are registered, and the directory of `media` is missing
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo fails with an error that it found no service `plex` and could not read the stack `media`

#### Scenario: Unknown service for an override

- **WHEN** the user runs `holo docker override nosuch --label a=b`
- **THEN** holo fails with an error that points to `holo docker ls`, and writes no file

#### Scenario: Address with a group

- **WHEN** the user runs `holo docker enable media/app/plex`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and changes nothing

## ADDED Requirements

### Requirement: Show managed containers

`holo docker ps [<stack>...]` SHALL query `docker ps -a --filter label=holo.managed=true` once without writing generated files or taking a stack lock. For selected stacks in order, it SHALL print aligned rows on stdout with service address, container name, state, and status, sorted by service and container name within each stack. When none match, stdout SHALL stay empty and stderr SHALL note it.

#### Scenario: Containers across stacks

- **GIVEN** the registered stacks `infra` and `apps` have running managed containers `caddy` and `web`
- **WHEN** the user runs `holo docker ps`
- **THEN** stdout lists `infra/caddy` before `apps/web` with their container name, state, and status aligned in columns
- **AND** holo writes no `.compose.auto*.yml` files

#### Scenario: Named single stack

- **GIVEN** the registered stacks `infra` and `apps` both have managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout lists only the containers of `apps`, without a `apps/` prefix

#### Scenario: No matching containers

- **GIVEN** a registered stack `apps` has no managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout is empty and stderr notes that no containers were found

### Requirement: Show service logs

`holo docker logs <service>` SHALL find the single managed container of that service (or of `--compose-service <name>`) and run `docker logs` with inherited stdio, forwarding `-f`/`--follow`, `-t`/`--timestamps`, `--tail <n>`, and `--since <time>`, and exiting with `docker`'s exit code. It SHALL fail when zero or more than one container matches, or when `--tail` is neither `all` nor digits.

#### Scenario: Stream logs with flags

- **GIVEN** the registered stack `apps` has a managed container `web` for service `web`
- **WHEN** the user runs `holo docker logs web --tail 50 --since 10m -t`
- **THEN** holo runs `docker logs -t --tail=50 --since=10m web` with inherited stdio and returns its exit code

#### Scenario: Helper service logs

- **GIVEN** `infra/dockflare` has a managed container `dockflare-cloudflared` for Compose service `dockflare-cloudflared`
- **WHEN** the user runs `holo docker logs dockflare --compose-service dockflare-cloudflared`
- **THEN** holo runs `docker logs dockflare-cloudflared`

#### Scenario: No container for service

- **GIVEN** `apps/web` has no managed container
- **WHEN** the user runs `holo docker logs web`
- **THEN** holo fails with an error naming `apps/web` and `holo docker up apps`

#### Scenario: Multiple replicas for logs

- **GIVEN** `apps/web` has two managed containers `web-1` and `web-2`
- **WHEN** the user runs `holo docker logs web`
- **THEN** holo fails with an error listing both container names

### Requirement: Restart a service

`holo docker restart <service>` SHALL find the managed container(s) of that service (or of `--compose-service <name>`), log a step, run `docker restart` on them, and log completion. It SHALL fail when no container matches and SHALL write no generated Compose files.

#### Scenario: Restart a running service

- **GIVEN** `apps/web` has a managed container `web`
- **WHEN** the user runs `holo docker restart web`
- **THEN** holo runs `docker restart web` and logs that `apps/web` restarted

#### Scenario: No container to restart

- **GIVEN** `apps/web` has no managed container
- **WHEN** the user runs `holo docker restart web`
- **THEN** holo fails with an error naming `apps/web` and `holo docker up apps`, and does not run `docker restart`

### Requirement: Run a command in a service container

`holo docker exec <service> -- <command...>` SHALL find the single running managed container of that service (or of `--compose-service <name>`) and run `docker exec -i` with inherited stdio, adding `-t` only when `--no-tty` is unset and both stdin and stdout are terminals, forwarding `--user` and `--workdir`, and exiting with `docker`'s exit code. It SHALL fail when no container matches, several match, or the container is not running, and SHALL never log `<command>` arguments.

#### Scenario: Run a command without a TTY

- **GIVEN** `apps/web` has a running managed container `web`
- **WHEN** the user runs `holo docker exec -u root -w /app -T web -- sh -c 'exit 7'`
- **THEN** holo runs `docker exec -i --user=root --workdir=/app web sh -c 'exit 7'` with inherited stdio and exits with code 7

#### Scenario: Container is stopped

- **GIVEN** `apps/web` has a managed container `web` in state `exited`
- **WHEN** the user runs `holo docker exec web -- sh`
- **THEN** holo fails with an error that `web` is not running and names `holo docker up apps`, without running `docker exec`

#### Scenario: Command arguments stay out of logs

- **GIVEN** `apps/web` has a running managed container `web`
- **WHEN** the user runs `holo -vv docker exec web -- env-check example-secret-arg`
- **THEN** holo's own logs on stderr do not contain `example-secret-arg`
