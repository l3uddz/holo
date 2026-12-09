## Architecture

### Module Ownership

- `crates/holo-docker/src/ops.rs` (new module): owns `ps`, `logs`, `restart`, and `exec`, plus container discovery via `docker ps -a --filter label=holo.managed=true`.
- `crates/holo-docker/src/lib.rs`: adds `Ps`, `Logs`, `Restart`, and `Exec` variants to `DockerCommand` and changes `holo_docker::run` to return `Result<ExitCode>` so passthrough commands (`logs` and `exec`) propagate the container command's exit code directly without printing an extra error banner.
- `crates/holo-docker/src/overrides.rs` / `crates/holo-docker/src/stack.rs`: share `is_compose_name` for `--compose-service` validation across `override`, `logs`, `restart`, and `exec`.
- `crates/holo/src/main.rs`: returns the `ExitCode` from `holo_docker::run`.
- `crates/holo-tui/src/action.rs` and `crates/holo-tui/src/palette.rs`: add routing, confirmation, and prefill entries for the four new subcommands.

### Container Discovery

holo already labels every container it deploys with `holo.managed=true` and `holo.stack=<stack folder name>`, and Docker Compose sets `com.docker.compose.service=<compose service name>`.

- `holo docker ps [<stack>...]` selects registered stacks with `target::select(&config, stacks, Order::InfraFirst)` and runs one `docker ps -a --filter label=holo.managed=true` query returning `holo.stack`, `com.docker.compose.service`, `Names`, `State`, and `Status` separated by tabs. It matches each selected stack by its folder name (`path.file_name()`), sorts containers within each stack by `(service, container_name)`, and prints aligned columns with `holo_log::write_rows`.
- `logs`, `restart`, and `exec` validate `--compose-service` (if provided) with `is_compose_name`, resolve `<service>` via `address::find`, and query `docker ps -a` filtered on `holo.managed=true`, `holo.stack=<stack_folder>`, and `com.docker.compose.service=<compose_service>`, verifying the returned labels in Rust as well.
  - Zero matches fail with a hint to run `holo docker up <stack>` first.
  - `logs` and `exec` require exactly one matching container; multiple matches fail with the container names and tell the user to run `docker logs` or `docker exec` directly.
  - `exec` also checks that the container's state is `running` before invoking `docker exec`.
  - `restart` passes all matching containers to `docker restart`, inside `interrupt::run`.

### Stdio, TTY, and Exit Codes

- `logs` and `exec` spawn `docker` with inherited `stdin`, `stdout`, and `stderr` and `config.exports()`, returning `ExitCode` (mapping termination by signal `s` to `128 + s`).
- `exec` always passes `-i` and passes `-t` only when `--no-tty` is false and both `stdin` and `stdout` are terminals.
- All flags with user-supplied values (`--tail`, `--since`, `--user`, `--workdir`) are passed as `--flag=value` so a value starting with `-` cannot be parsed as another Docker flag.

### Privacy and Secrets

- `holo docker exec` never logs the user's `<command>` arguments (even at `debug` or `trace`) and never includes them in error messages, because command arguments may hold secrets.
- `holo docker logs` and `holo docker exec` pass only `config.exports()` (the `HOLO_*` preferences) to `docker`, never `holo env` secrets.
- `docker logs` and `docker exec` run in the terminal in `holo tui` rather than the Output pane so streaming output and interactive sessions never enter the pane buffer.

### Complexity

Every helper stays small (cognitive complexity below 10), returns `anyhow::Result` with context, and uses no `unsafe`, `unwrap`, `expect`, or `panic` outside tests.
