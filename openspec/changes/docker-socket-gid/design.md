# Design

## Context

See proposal.md for the motivation.

- `Deployment::new` in `crates/holo-docker/src/deploy.rs` builds the environment of every `docker` command for a stack from `Config::exports()`.
- `holo docker ls`, `new`, `enable` and `disable` run no `docker`, and they don't change.
- On this development host, `docker context inspect --format {{.Endpoints.docker.Host}}` prints `unix:///var/run/docker.sock`. With `DOCKER_HOST=unix:///tmp/other.sock` it prints that path, and with `DOCKER_HOST=tcp://192.0.2.1:2375` it prints the TCP address. So the command already resolves `DOCKER_HOST`, `DOCKER_CONTEXT` and the current context the same way that holo's later `docker` commands do. It reads local configuration only and doesn't contact the daemon.

## Goals / Non-Goals

**Goals:**
- The template's proxy runs non-root on a standard rootful host, with no setup.
- A host where holo cannot know the GID gets a hint that names the exact command.

**Non-Goals:**
- Guessing for rootless Docker. There, the socket belongs to the user, and the container's user namespace changes what the GID means.
- Reaching through to the daemon, for example with `docker info`.

## Decisions

### Ask `docker` for the endpoint

holo could also work out the endpoint itself from `DOCKER_HOST`, `DOCKER_CONTEXT`, `~/.docker/config.json` and the context metadata. That duplicates the Docker CLI's rules, and it would break whenever they change. Running `docker context inspect` keeps one source of truth, the CLI that holo already drives. It costs one fast local command per stack and command.

### Detect only the socket the template mounts

The template mounts `/var/run/docker.sock`. A GID is only useful for that file, so holo checks that the endpoint is that file:
- **Same file.** It compares the device and inode of the endpoint path with those of `/var/run/docker.sock`, both after following links. The two paths can differ and still be one file; on Debian, `/var/run` is a link to `/run`.
- **A socket.** `FileTypeExt::is_socket` must be true, so a root-owned directory or regular file doesn't count.
- **Owned by root.** `MetadataExt::uid()` must be 0. With rootful Docker the socket is `root:docker`, and its GID is the one a container user needs. Rootless Docker and Docker Desktop own the socket as the user, and there the container may see different IDs.
- **Group read and write.** `mode() & 0o060` must be `0o060`. On Linux, connecting to a socket needs write access, so a mode-600 socket gives the group nothing.

`std::fs::metadata` follows links, and every check uses the `std::os::unix::fs` extension traits, so no `unsafe` is needed. When any check fails, holo sets nothing, and Compose's hint asks for `docker_gid`. `docker_gid` is then an override for a user who knows the GID the container sees. holo suggests no particular value for rootless or remapped setups, because the proxy's uid `65534` doesn't become the socket's owner in any of them.

### Code layout

- **`holo-config/src/key.rs`** gets `Key::DockerGid` (`docker_gid`, "GID of the Docker socket, for containers that use it"), validated like `uid` and `gid`. The preference wins, because `Config::get` already applies a `HOLO_DOCKER_GID` environment override.
- **`holo-docker/src/socket.rs`** (new) has two functions:
  - `pub(crate) fn docker_gid(env: &[(String, String)], dir: &Path) -> Option<u32>` runs the inspect through `Cmd::output`, then calls `gid_of`.
  - `fn gid_of(endpoint: &str, stat: impl Fn(&Path) -> io::Result<Socket>) -> Result<u32, &'static str>` holds the pure rules, so unit tests can feed it any metadata. `Socket` is a small struct of device, inode, uid, gid, mode and is-socket. It returns the reason as a static string for the `debug!` log: not a unix endpoint, not the mounted socket, not a socket, not owned by root, no group access, or cannot be read.
- **`deploy.rs`:** `Deployment::new` calls `socket::docker_gid` when `config.get(Key::DockerGid)` is `None`, and pushes `HOLO_DOCKER_GID` onto `env`. It logs at `debug!` either `using the Docker socket's GID <gid>` or the static reason. No log line names the endpoint or the path. Nothing warns: most stacks don't use the variable, and the one template that does stops with a precise hint.
- **`templates/dockflare.yml`:** the proxy's `user:` becomes `"65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}"`, and its comment is rewritten.

### Ordering

The inspect runs first, inside `Deployment::new`, before `compose::generate`. That way `down` and `config`, which also interpolate the template, get the variable too. The end-to-end tests that assert exact `docker` sequences gain it as the first line. When the preference is set, no inspect runs.

### Secrets

The GID is not a secret. The endpoint may be an `ssh://user@host` address, and a socket path may contain a user's name, so holo logs neither, only the GID or the static reason. `Cmd::output` already keeps the inspect's stdout out of logs and errors, and discards its stderr. `-v` still shows the command line, which holds only the fixed format string.

### Compose check (task 3.1)

This ran on the development host, with Docker Compose v5.8.0 and a socket at `/var/run/docker.sock` (`root:docker`, mode 660, reached through `/run`). The throwaway stack had a unique name, a temporary `HOLO_CONFIG` and dummy tunnel values. Only `holo docker config` and `docker compose config` ran:

- `holo -vv docker config` logged `using the Docker socket's GID 999`, and then `configuration is valid`.
- `docker compose config --format json` with that GID resolved `dockflare-socket-proxy`'s user to `65534:999`. The filter printed only that field.
- With `HOLO_DOCKER_GID` unset, and again with it empty, Compose failed with `required variable HOLO_DOCKER_GID is missing a value: run holo config set docker_gid <gid>`.

The stack was deleted afterwards. Whether the proxy, running as that user, can actually open the socket stays in #5's live acceptance.

## Risks / Trade-offs

- **[Extra command on every stack command]** → It's local and fast, and skipped when `docker_gid` is set.
- **[An unusual rootful setup where the socket's group is not what containers need]** → Setting `docker_gid` overrides detection.
- **[Rootless, remapped and Docker Desktop users get a stop on the Dockflare template]** → The hint names the command. The README says that `docker_gid` must be the GID that the container sees on the mounted socket, and that automatic support for those setups is out of scope.
- **[An inherited empty `HOLO_DOCKER_GID`, or one in a stack's `.env`]** → `Config::get` treats an empty environment value as unset, so detection runs and its value replaces the empty one in the `docker` environment. When nothing is detected, Compose may still take a value from the stack's `.env`, as with any variable. That's an expert override, and the `:?` hint covers an empty value.
- **[Not proven against a running proxy]** → `65534:<gid>` with every capability dropped opening the socket is checked in #5's live acceptance on the first real host.

## Migration Plan

None. Existing Dockflare services keep `user: "0:0"` until edited. A fresh `holo docker new --template dockflare` gets the new user.
