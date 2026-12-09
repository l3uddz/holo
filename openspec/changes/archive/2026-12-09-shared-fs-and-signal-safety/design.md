# Design

## Context

See `proposal.md` for motivation and scope. Currently, OS-level filesystem and signal helpers are scattered across `holo-config`, `holo-docker`, `holo-backup`, `holo-update`, and `holo-tui`. `holo-config` exports filesystem and lock helpers (`parent_dir`, `sync_dir`, `BackupLock`) only because it sits near the bottom of the crate graph, while `holo-docker/src/files.rs` keeps a weaker `write_atomic` and owns `Dir` (which blocks moving `guidance.rs` into `holo-agent`). Four modules also repeat `signal_hook` registration and `waitid(EXITED | NOWAIT)` + `kill_process_group` reaping, and `holo-docker/src/interrupt.rs` uses a `thread_local! static SESSION`.

## Goals / Non-Goals

**Goals:**

- Introduce one small leaf crate `crates/holo-sys` with zero dependencies on any domain crate (only `anyhow`, `rustix`, `signal-hook`, and `holo-log` if needed for wait notes — or pure callback hooks so `holo-sys` has zero `holo-*` dependencies).
- Make every atomic file write create a unique sibling file with `O_CREAT | O_EXCL` (`create_new`), never follow symlinks, clean up on failure, and support optional `0600` mode, `file.sync_all()`, and `sync_dir()`.
- Centralize directory-relative fd operations (`Dir`, `Entry`, `Version`), `parent_dir`, `sync_dir`, `shell_path`, advisory file locks, PID-reserving `waitid(NOWAIT)` reaping, and once-only conditional default signal registration in `crates/holo-sys`.
- Pass the Docker deployment interrupt handle explicitly through `Deployment` and `Cmd` instead of reading `thread_local!` global state.
- Keep every production function at cognitive complexity below 10, return `anyhow::Result` with context, and forbid `unsafe` and panics.

**Non-Goals:**

- Moving `guidance.rs` out of `holo-docker`, splitting `deploy.rs`, or refactoring `holo-backup` domain modules (handled in `refactor-crate-boundaries`).
- Introducing per-stack Docker locks (handled in `docker-stack-lock`).
- Changing any CLI flags, exit codes, or log formats.

## Decisions

### 1. New leaf crate `crates/holo-sys` with zero `holo-*` dependencies

`crates/holo-sys` will sit below `holo-config`, `holo-docker`, `holo-backup`, `holo-update`, `holo-tui`, and (in the follow-up change) `holo-agent`. Giving it zero internal `holo-*` dependencies avoids cycles and keeps compilation fast. Modules inside `crates/holo-sys`:

- `fs.rs`: `parent`, `parent_dir`, `hidden_sibling`, `sync_dir`, `AtomicWrite` / `replace` (unique `.<name>.<pid>.<n>.tmp` via `create_new(true)`, configurable mode `Default | Private | Mode(u32)` and `sync: bool`, automatic cleanup on error), `remove_if_present`, `remove_existing`, `is_regular`, `shell_path`.
- `dir.rs`: `Dir`, `Entry`, `Version`, `FILE_LIMIT`, `ACL`, `read_rest`, `cannot_read` moved verbatim from `crates/holo-docker/src/files.rs`.
- `lock.rs`: low-level `open_lock(path)` (`O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC`, mode `0600`) and `try_lock` / `lock_waiting(path, on_wait: impl FnOnce())` helpers. `holo-config` retains the domain-specific `Lock` and `BackupLock` wrappers (and `BackupLockHeld` error text) on top of `holo_sys::lock`.
- `process.rs`: `wait_exited_nowait(pid)` (`retry_on_intr(|| waitid(WaitId::Pid(pid), EXITED | NOWAIT))`) and `kill_group(pid, signal)` helper so `holo-docker/src/interrupt.rs`, `holo-backup/src/signals.rs`, and `holo-tui/src/runner.rs` share the exact PID-reservation pattern.
- `signals.rs`: process-wide `ConditionalDefaults` helper that registers `signal_hook::flag::register_conditional_default` at most once per signal (using a `LazyLock` + `Mutex` registry) and returns an RAII guard that restores default handling on drop. This eliminates the leaked per-call registrations in `holo-docker/src/overrides.rs::EditorSignals` and unifies the identical setup in `interrupt.rs` and `holo-tui/src/terminal.rs`.

*Alternative considered:* Keeping shared helpers inside `holo-config` and `holo-log`. Rejected because `holo-config` already mixes preferences, `holo env`, and OS utilities, and `holo-agent` would still have to pull `holo-docker` or `holo-config` would have to absorb `rustix` directory-fd and signal dependencies unrelated to configuration.

### 2. Preserve `.<file name>.<pid>.<n>.tmp` naming and add `sync_dir` to `holo-config`

`openspec/specs/host-preferences/spec.md` specifies `.<file name>.<pid>.<n>.tmp` with `create_new`, file fsync, rename, and cleanup on failure. `holo_sys::fs::replace` preserves that exact naming and adds `sync_dir(parent_dir(path))` when durable sync is enabled (`holo-config` saves `config.toml` and `env.toml` with `sync = true`; `holo-docker` writes ephemeral `.compose.auto.*` files with `sync = false`, and `scaffold.rs` writes new `compose.yml` with `sync = true`). `holo-update/src/install.rs` can also delegate to `holo_sys::fs::replace` with explicit mode `0o755` / `0o644` and `sync = true`.

### 3. Explicit `&Interrupt` handle in `holo-docker`

Replace `thread_local! static SESSION` in `crates/holo-docker/src/interrupt.rs` with an explicit `Session` / `Interrupt` handle created by `interrupt::Scope::start()` in `holo-docker/src/lib.rs` (for `up`, `down`, and `config`) and passed as `Option<&Interrupt>` (or a `Noop` default in `Deployment::new` / `Cmd::new`) into `Deployment`, `Cmd`, `cleanup`, and `dns`. Read-only or non-deployment callers (`view.rs`, `overview.rs`, `socket.rs`, tests) simply pass no interrupt handle, matching `holo-backup/src/signals.rs`.

### 4. Consistent `shell_path` formatting

Move `git.rs`'s `shell_path` (leaving safe ASCII `[A-Za-z0-9/._-]` unquoted, single-quoting with `'\''` otherwise) into `holo_sys::fs::shell_path` and use it in both `holo-docker/src/git.rs` and `holo-backup/src/snapshot.rs` (checking existing snapshot error-message tests and adjusting if a test asserts quotes on simple paths).

### 5. Secret handling

`holo-sys` never logs file contents, environment variables, or command arguments. `AtomicWrite` for `Mode::Private` sets `0600` at open time (`OpenOptionsExt::mode(0o600)`) and restricts permissions on the open fd before writing any byte, preserving `env.toml` secret protection. Error messages name only file paths and OS error kinds, never file contents.

## Risks / Trade-offs

- [Risk] `holo-backup/src/snapshot.rs` tests or specs might assert single quotes around simple paths from `shell_path`. → Mitigation: Check `snapshot.rs` unit tests and `backup` spec before switching `snapshot.rs`; keep always-quoting if a spec explicitly requires quotes on `btrfs` recovery hints, or expose `shell_quote` + `shell_path` only if two distinct rules are spec-mandated.
- [Risk] Removing `thread_local!` in `holo-docker/src/interrupt.rs` touches `Deployment`, `Cmd`, `dns.rs`, and `cleanup.rs` signatures. → Mitigation: Keep `Cmd::interrupt(Option<&Interrupt>)` as an optional builder method so callers that do not run inside a deployment stay concise and cognitive complexity stays below 10.
- [Risk] Sharing one conditional-default signal flag across `interrupt.rs`, `overrides.rs`, and `terminal.rs` must not conflict if two scopes nest (never happens in CLI today, could happen in tests). → Mitigation: Use a per-signal active-scope counter (`AtomicUsize`) or dedicated flag per signal group guarded by a `Mutex` so defaults stay disabled while any scope is active and re-enable when the last scope drops.
