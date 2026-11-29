## ADDED Requirements

### Requirement: Socket proxy user

`<name>-socket-proxy` SHALL run as `65534:${HOLO_DOCKER_GID}`, so that it opens the Docker socket through the socket's group and not as root. When Compose resolves `HOLO_DOCKER_GID` as unset or empty, Compose SHALL stop with the hint `run holo config set docker_gid <gid>`.

#### Scenario: Detected GID

- **GIVEN** `holo docker new core dockflare --template dockflare` created the service, `docker_gid` is unset, and holo detects the GID 989
- **WHEN** Compose resolves the stack for `holo docker config`
- **THEN** `dockflare-socket-proxy` has the user `65534:989`

#### Scenario: No GID

- **GIVEN** `holo docker new core dockflare --template dockflare` created the service, holo detects no GID, and `docker_gid` is unset
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo config set docker_gid <gid>`
