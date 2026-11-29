# Proposal

## Why

The `dockflare` template runs its Docker socket proxy as uid 0. That's because the proxy image's own user, `65534`, can open the socket only with the host's `docker` group ID, and that ID differs between hosts: two example hosts have 999 and 989. The README tells users to set `user: "65534:<gid>"` in `compose.local.yml`. Most people who set up a host without an agent won't do that, so the uid-0 default is the security level everyone gets. This change delivers issue #15: holo finds the GID itself, so the template runs the proxy non-root everywhere.

## What Changes

- **New preference `docker_gid`.** It is exported as `HOLO_DOCKER_GID`, must be an unsigned 32-bit number, and has no default.
- **Detection.** Before `holo docker up`, `config` and `down`, when `docker_gid` is not set, holo runs `docker context inspect --format {{.Endpoints.docker.Host}}` with the environment its other `docker` commands get. When the endpoint is a `unix://` path that is the same socket file as `/var/run/docker.sock`, which is the socket the template mounts, holo passes the socket's group ID to its `docker` commands as `HOLO_DOCKER_GID`. The socket must also be owned by root, with group read and write.
- **When holo detects nothing.** holo sets no value in each of these cases:
  - a `tcp://`, `ssh://` or `npipe://` endpoint;
  - another socket path;
  - a socket that isn't owned by root, as with rootless Docker or Docker Desktop;
  - a socket without group read and write;
  - a path that isn't a socket, or can't be read;
  - a failed `docker context inspect`.

  The check itself never fails a command.
- **The template.** The `dockflare` template's socket proxy runs as `65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}` instead of `0:0`. Without a value, Compose stops with that hint.
- **README.** The new preference and the detection are documented. The advice to edit `compose.local.yml` for the proxy's user is removed.

Generated files are unchanged.

## Non-goals

- Detecting the GID for plugins. Only holo's own `docker` commands get the detected value. A plugin sees `HOLO_DOCKER_GID` only when `docker_gid` is set.
- Rootless Docker, user-namespace remapping, and Docker Desktop. holo doesn't guess for them. There, `docker_gid` is an override for users who already know which GID the container sees for the mounted socket.
- Changing services already created from the template. A file created by an earlier template keeps its `user: "0:0"` until the user edits it. Versioned templates are on the roadmap.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: the supported keys and the value checks gain `docker_gid`.
- `stack-deployment`: holo detects the socket's GID before Compose commands, and `up` runs one more read-only `docker` command first.
- `service-management`: the Dockflare template's socket proxy runs as `65534` with the Docker GID.

## Compatibility

Existing stacks deploy the same way. holo adds one variable, `HOLO_DOCKER_GID`, which follows the `HOLO_*` rule. It also runs one more read-only command, `docker context inspect`, which doesn't contact the daemon. A stack that doesn't use `HOLO_DOCKER_GID` sees no other difference.

## Impact

- `crates/holo-config/src/key.rs`: the new key.
- `crates/holo-docker`: a new `socket.rs` for detection, `deploy.rs` adds the variable to the `docker` environment, and `templates/dockflare.yml` gets the new user.
- `crates/holo/tests/cli.rs`:
  - the fake `docker` answers `context inspect`;
  - the command-sequence assertions gain that call;
  - the `holo config` list output gains the key.
- `README.md` and the three specs.
