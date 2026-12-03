## MODIFIED Requirements

### Requirement: Service folders holo cannot check

`holo docker up` and `holo docker config` SHALL fail with exit 1 when holo cannot check an entry of the stack folder for its `compose.yml`, before any `docker compose` command and before any generated file changes. The error SHALL name the stack folder, say to make every folder in it readable for holo or move the folder out of the stack, and give the cause. `holo docker down` SHALL keep working.

#### Scenario: Service folder holo cannot enter

- **GIVEN** the stack `stack` with the services `redis` and `cloudflared`, and a folder `redis` that holo may not enter
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo fails with `cannot check the services of stack folder <root>; make every folder in it readable for holo, or move the folder out of the stack` and the cause `cannot read <root>/redis/compose.yml`, runs no `docker compose` command, and leaves `.compose.auto.yml` as it was

#### Scenario: Down with a folder holo cannot enter

- **GIVEN** the same stack
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs `docker compose … down --remove-orphans`, as for any other stack

#### Scenario: Only service folder holo cannot enter

- **GIVEN** a stack with the marker `.holo-stack`, no base `compose.yml`, and one service `redis` whose folder holo may not enter
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails with the same error, instead of noting that the stack has no services, and runs no `docker compose` command
