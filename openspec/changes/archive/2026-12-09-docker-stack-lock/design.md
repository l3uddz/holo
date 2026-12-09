# Design

## Context

See `proposal.md` for motivation and scope. `crates/holo-sys/src/lock.rs` (from `shared-fs-and-signal-safety`) already provides symlink-safe `0600` advisory lock file opening (`O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC`) and non-blocking `try_lock`. `holo_config::is_stack_name` restricts stack names to ASCII letters, digits, `_`, `.`, and `-` starting with a letter or digit, so `stack-<name>.lock` can never contain path separators or `..`.

## Goals / Non-Goals

**Goals:**

- Prevent concurrent `holo docker up`, `down`, and `config` runs (including validation run by `holo docker override`) on the same stack from racing on `.compose.auto*.yml` files or `docker compose`.
- Keep lock files strictly outside stack git repositories and isolated per `HOLO_CONFIG` directory so tests using temporary `HOLO_CONFIG` paths stay completely isolated.
- Keep cognitive complexity below 10, return `anyhow::Result` with context, and never panic.

**Non-Goals:**

- Blocking/waiting on a held stack lock.
- Locking `holo backup`'s quiet `view.rs` Compose resolution (it writes `.compose.auto.view.yml` and runs no deployment step).
- Locking `holo docker ls`, `enable`, or `disable`.

## Decisions

### 1. Lock placement: `<config_dir>/locks/stack-<name>.lock`

- Derive the lock path from `holo_sys::fs::parent_dir(config.path()).join("locks").join(format!("stack-{name}.lock"))`.
- Validate `holo_config::is_stack_name(name)` defensively before joining so a malformed name can never escape `locks/`.
- Create `locks/` with `DirBuilder::new().recursive(true).mode(0o700)` if missing, and open the lock file with `holo_sys::lock::open_lock` (`O_NOFOLLOW | O_CLOEXEC`, mode `0600`).
- Never remove the lock file (same invariant as `.config.toml.lock` and `backup.lock`: removing a lock file lets two processes lock different inodes).

*Alternative considered:* Placing `.holo-stack.lock` in each stack root. Rejected because stacks are commonly tracked in git (and backed up by `holo backup`), so a lock file in the stack root would pollute `git status` and backups.

*Alternative considered:* Placing locks in `$XDG_STATE_HOME/holo/locks/`. Rejected because integration tests isolate state via `HOLO_CONFIG` in temporary directories; placing locks next to `config.toml` (just like `backup.lock` and `.config.toml.lock`) keeps every test automatically isolated without extra environment variables.

### 2. Ownership and acquisition points

- Add `crates/holo-docker/src/lock.rs` with `pub(crate) struct StackLock` and `StackLock::take(config: &Config, name: &str) -> Result<Self>`.
- Acquire `let _lock = StackLock::take(self.config, self.name)?;` at the very start of `Deployment::up`, `Deployment::down`, and `Deployment::config` — before `remove_leftover_staging`, `generated_files`, `generate`, or any `docker` command.
- `Deployment::resolved_for_backup` (used by `view.rs`) does not acquire `StackLock`.
- For multi-stack commands (`holo docker up apps media`), `each` runs one stack closure at a time, so `StackLock` is held only for the active stack and released before moving to the next stack. When one stack is held by another process, `each` logs the error for that stack and continues or returns failure according to its existing multi-stack contract.

### 3. Error behavior and secrets

- On `TryLockError::WouldBlock`, return `StackLockHeld(name)` formatted as:
  `another holo command is already running on stack \`<name>\`; try again when it ends`
- Lock files are empty and contain no secrets. Error messages name only the stack name or lock file path.

## Risks / Trade-offs

- [Risk] `holo docker up` checks `socket::docker_gid` inside `Deployment::new` before `up()` acquires `StackLock`. → Mitigation: `docker_gid` only runs a read-only `docker context inspect` when `docker_gid` is unset; alternatively, moving `StackLock::take` before `Deployment::new` (or acquiring it at the start of `up`/`down`/`config` and making `Deployment::new` not run `docker` until needed, or taking `StackLock` before `Deployment::new` in `lib.rs` and `overrides.rs`) guarantees zero `docker` commands run when locked. Take `StackLock` before running `docker_gid` (e.g. lazily resolve `docker_gid` after acquiring the lock, or acquire `StackLock` before `Deployment::new`) so the spec scenario ("runs no `docker` command for `apps`") holds unconditionally even when `docker_gid` is unset.
