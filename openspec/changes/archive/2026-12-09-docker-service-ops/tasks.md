## Tasks

- [x] 1.1 `feat(docker): add ps, logs, restart and exec commands` — Share `is_compose_name` between `overrides.rs` and `ops.rs`, implement `crates/holo-docker/src/ops.rs` with unit tests, wire `Ps`, `Logs`, `Restart`, and `Exec` in `crates/holo-docker/src/lib.rs`, propagate `ExitCode` in `crates/holo/src/main.rs`, and add end-to-end tests in `crates/holo/tests/cli.rs`.
- [x] 1.2 `feat(tui): route and prefill docker service operation commands` — Update `PANE_COMMANDS`, `TERMINAL_COMMANDS`, `CONFIRM_COMMANDS`, `PREFILLS`, and unit tests in `crates/holo-tui/src/{action,palette}.rs`.
- [x] 1.3 `docs(docker): document ps, logs, restart and exec` — Update `docs/deploy.md`, `docs/tui.md`, `crates/holo-agent/topics/services.md`, `AGENTS.md`, `.coderabbit.yaml`, sync delta specs into `openspec/specs/`, and run `openspec validate --all --strict` and `mise run ci`.
