# Tasks

## 1. Attach controllers live only

- [x] 1.1 In `crates/holo-docker/src/ingress.rs`, remove `ControllerNet`, `ControllerNetworks` and `Settings::controller_networks`, and declare only the stack's own ingress networks. Update the unit tests: controllers get no entry, a controller next to a routed service leaves only the service wired. Verify with `cargo test -p holo-docker`.
- [x] 1.2 In `crates/holo-docker/src/deploy.rs`, drop discovery from `wire_overrides`, record the declared controller kinds in `Wired`, build the attach targets on `up` (own networks plus discovered networks for declared kinds, failing `up` when discovery fails), and attach before and after `docker compose up -d`. Update the CLI tests in `crates/holo/tests/cli.rs`. Verify with `cargo test -p holo --test cli`.

- [x] 1.3 Before `up -d`, detach the stack's controllers from the managed networks of that kind that belong to no registered stack, with `docker network disconnect`; the pass after `up -d` only attaches. Add a CLI test, and extend the real-Docker test with `holo stack rm` and a check that the same controller left that network.

## 2. Compose project label

- [x] 2.1 Add `compose::PROJECT_LABEL` and pass the resolved project name to `ensure_networks`, which adds `--label com.docker.compose.project=<project>` to the stack default and own ingress networks it creates. Update the expected `docker network create` lines in `crates/holo/tests/cli.rs`.

## 3. Real Docker, docs and specs

- [x] 3.1 In `crates/holo/tests/docker_real.rs`, check the project label, that a new routed stack attaches the controller live and the next `up` of the controller stack keeps the same container, and that a recreated controller joins every per-stack network again. Verify they compile with `cargo test -p holo --test docker_real --no-run`; they run in CI.
- [x] 3.2 Update `docs/networks.md`, `docs/routes.md` and the `routes` agent topic where they describe how controllers join networks.
- [x] 3.3 Run `mise run ci` and `openspec validate --all --strict`, sync the delta specs into `openspec/specs/`, and archive this change.
