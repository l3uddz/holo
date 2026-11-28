# Agent guide

## Layout

Cargo workspace; run commands from the repository root.

- `crates/holo`: the binary. Parses the CLI, sets up logging, loads the
  config, dispatches built-in commands, and runs external `holo-<name>`
  plugins (`src/plugin.rs`).
- `crates/holo-config`: host preferences (`holo config`), stored as TOML and
  exported to child processes as `HOLO_*` variables. `src/key.rs` is the single
  list of keys, defaults and validation; add new preferences there.
- `crates/holo-docker`: `holo docker`. `stack.rs` finds the stack and its
  services, `compose.rs` writes `compose.auto.yml`, `mounts.rs` creates
  bind-mount paths, `registry.rs` handles GHCR login, and `exec.rs` runs
  `docker`.

Each built-in command is its own crate exposing a clap `Args` type and a
`run` function, and the binary wires them together. Shared concerns live in
their own crate (as `holo-config` does) rather than in the binary. Add a
crate only when a command or a shared concern needs one.

## Principles

- KISS and YAGNI: build what a current command needs. Note future ideas in
  the README roadmap instead of adding speculative abstractions or options.
- DRY: one source of truth per fact (keys in `key.rs`, Compose arguments in
  `compose::command`, task definitions in `mise.toml` and reused by CI).
- SOLID: small modules with one job; commands depend on narrow inputs
  (`&Config`, `&Stack`) rather than global state.
- Libraries return `anyhow::Result` with context; only the binary prints
  errors. Never panic in non-test code: `unwrap`, `expect` and `panic` are linted.
- `unsafe` is forbidden.

## Compatibility

`holo docker` must keep working with existing stacks that were deployed by
the old `stack.sh` script:

- `compose.auto.yml` output is byte-for-byte that script's output: the
  `include:` header, `  - ./<group>/<service>/compose.yml` lines, `core` then
  `app`, byte-order sort, and the `# No core/* or app/* compose.yml found`
  placeholder. The tests in `compose.rs` and `stack.rs` pin this; do not change
  it without a migration plan.
- `docker compose` runs from the stack root with `-f compose.yml -f
  compose.auto.yml`, so the project name stays the same.
- holo only adds `HOLO_*` variables; it never sets a stack's own variable names.

## Logging and output

Use `tracing`: `info!` for each user-visible step, `debug!` for commands and
decisions, `trace!` for detail such as exported variables, `warn!` for
recoverable problems. Logs go to stderr. Only command results (such as
`holo docker ls` or `holo config get`) go to stdout. Never log secrets: the
GHCR token travels on stdin, and `docker compose config` output, which may
hold resolved secrets, is never printed.

## Privacy

This repository is intended to be public. Never commit hostnames, IP
addresses, domains, usernames, tokens or other details of a real deployment.
Use documentation values such as `example.com` and `192.0.2.0/24`.

## Checks

Run `mise run ci` before pushing; it runs exactly what CI runs:

- `mise run check`: `cargo fmt --check`, clippy (`-D warnings`, pedantic and
  cargo groups enabled in `Cargo.toml`), rustdoc (`-D warnings`), `typos`,
  `actionlint`.
- `mise run test`: unit tests and the end-to-end tests in
  `crates/holo/tests/cli.rs`, which put fake `docker` and plugin scripts on
  `PATH` and use a temporary `HOLO_CONFIG`.
- `mise run deny`: `cargo deny check`.
- `mise run msrv`: builds on the `rust-version` in `Cargo.toml`.

Add or update tests with every behavior change. Keep `Cargo.lock` committed.

## Git workflow

- `main` is protected: every change lands through a pull request with passing
  CI, using a merge commit (squash and rebase merges are disabled). Head
  branches are deleted on merge.
- Branch from `main` with a prefix such as `feat/`, `fix/`, `docs/`, `chore/`.
- Commit messages and PR titles use Conventional Commits:
  `<type>(<scope>)[!]: <summary>`, with a lowercase type from `feat`, `fix`,
  `docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `style` or
  `revert`, and a scope such as `docker`, `config`, `cli` or `ci`.
- Follow [.github/pull_request_template.md](.github/pull_request_template.md).
  Record the checks that actually ran.
- A human merges pull requests. Never merge or enable auto-merge yourself.
