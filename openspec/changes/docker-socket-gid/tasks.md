# Tasks

## 1. The preference

- [x] 1.1 Add `Key::DockerGid` (`docker_gid`, exported as `HOLO_DOCKER_GID`, no default) to `crates/holo-config/src/key.rs`, after `gid`, validated as an unsigned 32-bit number like `uid` and `gid`.

  Tests:
  - unit tests for valid and invalid values;
  - update the end-to-end `holo config list` test in `crates/holo/tests/cli.rs`;
  - add a test that `holo config set docker_gid docker` fails and leaves the file unchanged.

  Verify with `cargo test -p holo-config` and `cargo test -p holo --test cli`. Commit: `feat(config): add the docker_gid preference`

## 2. Detection

- [x] 2.1 Add `crates/holo-docker/src/socket.rs`, with `docker_gid` and the pure `gid_of`, as design.md describes. Call it from `Deployment::new` when `docker_gid` is unset, and add `HOLO_DOCKER_GID` to the `docker` environment. The log lines carry only the GID or a static reason, never the endpoint or a path.

  Unit-test `gid_of` with injected metadata for:
  - the mounted socket: same device and inode, root-owned, mode 660;
  - the same socket through another path, such as `/run/docker.sock`;
  - a root-owned socket that is another file;
  - a user-owned socket;
  - mode 600;
  - a directory or a regular file;
  - `tcp://`, `ssh://user@host` and `npipe://` endpoints;
  - empty output, and output with a trailing newline;
  - a stat error.

  In `crates/holo/tests/cli.rs`:
  - Make the fake `docker` answer `context inspect` with the contents of `$HOLO_TEST_DIR/endpoint`, or fail when `$HOLO_TEST_DIR/inspect-fails` exists.
  - Add the inspect as the first line of every exact command sequence of `up`, `down` and `config`.
  - Update the prefix assertions too, such as the `starts_with` at the top of the routed config test.

  End-to-end tests:
  - `docker_gid` set to `1001` gives `HOLO_DOCKER_GID=1001` in `docker.env`, and no inspect;
  - `HOLO_DOCKER_GID=1001` in holo's environment gives the same;
  - an endpoint of `ssh://admin@192.0.2.1` gives no `HOLO_DOCKER_GID`, and with `-vv` neither `admin` nor `192.0.2.1` appears on stderr;
  - a failing inspect still deploys a stack that doesn't use the variable;
  - `holo docker config --all` with two registered stacks runs the inspect twice.

  The positive detection path is covered by the unit tests, because a test can't rely on a real root-owned socket.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): detect the Docker socket GID for compose`

## 3. The template and docs

- [x] 3.1 Change the socket proxy in `crates/holo-docker/src/templates/dockflare.yml` to `user: "65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}"`, with a comment that explains the detection and the preference. Update the template unit test.

  Check with a real Compose, read-only, on this development host:
  - Make a throwaway stack with a unique directory name, a temporary `HOLO_CONFIG`, and dummy tunnel values.
  - With `holo -vv docker config` and the real `docker`, confirm that detection ran. The `debug` line names the host's `docker` GID, and the configuration is valid.
  - Separately, run `docker compose config --format json` in that stack with `HOLO_DOCKER_GID` set to that GID and dummy values for the rest. Print only the proxy's resolved `user` and check that it is `65534:<gid>`.
  - Run the same Compose command with `HOLO_DOCKER_GID` unset and empty, and check that it fails with the `holo config set docker_gid` hint.

  Run no command that changes containers, images or networks, and delete the stack afterwards. Verify by recording the results in design.md. Commit: `feat(docker): run the dockflare socket proxy without root`

- [x] 3.2 README:
  - add `docker_gid` to the preference table;
  - describe the detection: it covers only the root-owned socket at `/var/run/docker.sock` with group access. For rootless Docker, user-namespace remapping or Docker Desktop, `docker_gid` must be the GID the container sees on the mounted socket, and these setups are not supported automatically;
  - replace the Dockflare limit about uid 0.

  Verify by reading the README against the delta specs. Commit: `docs(readme): describe the detected Docker GID`

## 4. Integration

- [x] 4.1 Sync the delta specs into `openspec/specs/host-preferences`, `stack-deployment` and `service-management`, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the docker socket gid specs`
- [ ] 4.2 Archive the change with `openspec archive docker-socket-gid --skip-specs`, and validate again. Commit: `docs(openspec): archive the docker socket gid change`
- [ ] 4.3 Run `mise run ci` on the final tree.

## Workflow follow-up

- Open the PR from `feat/15-docker-gid` into `main` with `Closes #15`.
- Add to #5's live acceptance: on the first real host, the proxy runs as `65534:<gid>` with every capability dropped, and a proxied Docker API call from Dockflare succeeds.
