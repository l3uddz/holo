# Proposal

## Why

`holo config` and `holo env` serialize file edits with `.config.toml.lock`, and `holo backup`, `holo restore`, `holo update`, and `holo plugin` serialize with `backup.lock`, but `holo docker up`, `holo docker down`, and `holo docker config` take no lock. Two concurrent runs on the same stack (for example from `holo tui` and a terminal, or a coding agent and an operator) can race on `.compose.auto.yml`, `.compose.auto.next.yml`, `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, and `.compose.auto.ingress.yml`, or collide in `docker compose`.

There is no GitHub issue for this change. This change builds on `shared-fs-and-signal-safety`.

## What Changes

- `holo docker up`, `holo docker down`, and `holo docker config` (including validation run by `holo docker override`) take an exclusive, non-blocking per-stack advisory lock before touching a stack's generated Compose files or running `docker` for that stack, and release it when that stack finishes.
- The lock file lives in holo's configuration directory under `locks/stack-<name>.lock` (next to `config.toml`), created with mode `0600` (directory mode `0700`), without following a symbolic link, and is never removed. Stack repositories stay clean with no lock files inside them.
- When another holo command already holds that stack's lock, holo fails immediately with an error naming the stack and exits with a failure code, without changing any generated file or running `docker`.
- When a command targets multiple stacks, holo locks one stack at a time, so two commands acting on different stacks can run concurrently without deadlocking.
- Read-only commands (`holo docker ls`, `holo tui` refreshes, and `holo backup`'s quiet Compose resolution via `.compose.auto.view.yml`) take no per-stack lock.

No command, option, preference (`holo config` key or `HOLO_*` variable), or generated Compose file is added, changed, or removed. Existing stacks deploy the same way. No migration note is needed.

### Non-goals

- Waiting (blocking) on a held stack lock: `holo docker up` can pull images for minutes, so failing immediately like `backup.lock` gives clearer feedback and avoids deadlocks.
- Placing lock files inside stack directories or git repositories.
- Locking `holo docker ls`, `holo docker enable`, `holo docker disable`, or `holo backup`'s read-only view.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: `up`, `down`, and `config` take an exclusive per-stack lock under the configuration directory and fail immediately when another holo command already holds it.

## Impact

- `crates/holo-docker`: add a small `StackLock` helper built on `holo_sys::lock::open_lock`, acquired at the start of `Deployment::up`, `Deployment::down`, and `Deployment::config`.
- Tests: unit tests for `StackLock` (mode `0600`, symlink refusal, contention, release) and end-to-end tests in `crates/holo/tests/cli.rs` (contention fails `up`/`down`/`config` before touching files or running `docker`; different stacks do not block each other).
- Docs: update `docs/deploy.md` and `AGENTS.md` to mention the per-stack lock.
