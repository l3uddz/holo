# Proposal

## Why

Signal handling, child process reaping, cross-stack network lifecycle locking, and TUI terminal lifecycle contain concurrency and reliability defects across `holo-sys`, `holo-backup`, `holo-docker`, and `holo-tui`:
- `holo-backup` never registers conditional signal defaults, drops a second `SIGINT`/`SIGTERM`/`SIGHUP` while cleanup or `rclone` runs, and holds its helper mutex across blocking `docker kill` calls.
- `holo-docker` overwrites inherited `SIG_IGN` (breaking `nohup`), holds `session.state` across final `child.wait()`, leaks reaped PIDs in `State::group` on `Cmd::output_or_message`, and in `overrides.rs` orphans editors on `SIGTERM` while swallowing direct `SIGHUP`.
- Concurrent `holo docker up`/`down` on different stacks can delete each other's shared `holo_link_*` networks between `ensure_networks` and `cleanup::remove_unused`, and `<config_dir>/locks` is not verified against symlinks.
- `holo tui` leaves the terminal in raw mode on external `SIGINT`/`SIGQUIT`, allows background thread panics during `handoff()` to corrupt the foreground child's TTY, never escalates Ctrl-C to `SIGKILL` for `docker_deployment`, skips restarting after a self-update when a post-update step exits non-zero, orphans background refresh/remote subprocesses on exit or `exec`, and has palette, summary, scroll, and throughput bugs.

There is no GitHub issue for this change. This change builds on `harden-security-and-data-safety`.

## What Changes

- **Shared `unignored` signal helper and try-shared lock (`holo-sys`)**: expose a helper reading `/proc/self/status` `SigIgn` with an explicit `Unknown` outcome when `/proc/self/status` is unreadable (so deploy/backup fall back to registering all signals while foreground-child handling stays conservative), plus `try_lock_shared` in `holo-sys::lock`.
- **Harden `holo-backup` signal handling (`holo-backup`)**: preserve inherited `SIG_IGN`, register `ConditionalDefaults`, keep the signal worker running so a second signal escalates (`SIGKILL` to active `rclone`/helpers, preserving `backup-stopped` with a recovery hint, and exiting immediately), release `state.children` before blocking `docker kill` calls, and retry `docker kill` once after killing a starting `docker run` client.
- **Harden `holo-docker` signal, child-reaping, and editor lifecycle (`holo-docker`)**:
  - Filter `Scope::start` and `EditorSignals::new` through `unignored()` (falling back to all signals on `Unknown` in `Scope::start`).
  - Drop `session.state` before final `child.wait()` in `Interrupt::wait()`.
  - Make `Cmd::output_or_message` drain stdout/stderr concurrently and reap via `self.interrupt.wait()` so `State::group` never retains a reaped PID.
  - Trim whitespace-only `$VISUAL`/`$EDITOR`, check both `SIGTERM` and `SIGHUP` in `EditorSignals::wait()`, and forward termination cleanly to the editor process instead of orphaning it behind `sh`.
- **Coordinate cross-stack network lifecycle (`holo-docker`)**: add a host-wide advisory lock `<config_dir>/locks/networks.lock` (acquired via an interruptible `try_lock_shared` poll loop during `up` from `ensure_networks` through `up -d`; exclusive non-blocking `try_lock` in `cleanup::remove_unused` that skips cleanup if another deploy is in flight), handle concurrent `docker network create` races idempotently, and reject a symlinked `<config_dir>/locks` directory.
- **Fix `holo-tui` terminal safety, background thread cleanup, and UI responsiveness (`holo-tui`)**:
  - Catch external `SIGINT`/`SIGQUIT` into shutdown flags checked by `check_session()` while the TUI owns the screen (restoring terminal state and stopping the pane child group), while preserving inherited `SIG_IGN`.
  - Guard panic-hook teardown with `SCREEN_ACTIVE` and an RAII `ScreenGuard` so background panics during `handoff()` cannot corrupt `$EDITOR`/`docker exec`.
  - Replace `Runner::interrupted: bool` with 3-state `InterruptStage { None, Soft, Hard }` so a third Ctrl-C force-kills (`SIGKILL`) hung `docker_deployment` commands.
  - Restart `holo tui` after `Destination::Restart` whenever the `holo` binary `(dev, ino)` changed on disk, even if a later plugin/template/guidance step exited non-zero.
  - Pause `Refresh` around `handoff()` and track/stop background `docker`/`rclone`/`systemctl` probe child groups on exit or `exec`.
  - Fix Backups summary error rendering (`one_line`), command-palette `Ctrl-U` and unhandled-key selection resets, `BATCH_SIZE` output draining wait, `Confirm` scroll clamping, downward scroll preserving follow mode, and `saturating_sub` in `dialogs.rs`.

No new commands, options, or preferences (`holo config` keys or `HOLO_*` variables) are added or removed. One internal lock file `<config_dir>/locks/networks.lock` is added alongside the existing `locks/stack-<name>.lock` files. Existing valid stacks deploy the same way.

**Backwards compatibility & migration notes (`docs/upgrade-notes.md`)**:
- Hosts where `<config_dir>/locks` is a symbolic link were previously accepted; after this change, `holo docker up`, `down`, and `config` refuse a symlinked `locks` directory until it is replaced with a real directory. Add a note to `docs/upgrade-notes.md`.

### Non-goals

- Community-template/backup security fixes (`harden-security-and-data-safety`).
- YAML editor parser fixes, restore cleanup, `rclone` env hardening, DNS/deploy edge cases, and host diagnostics (`fix-correctness-and-edge-cases`).
- Crate splitting and cross-crate DRY consolidation (`refactor-workspace-modularity-and-dry`).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `backup`: preserve inherited signal ignores, restore default signal handling on exit, escalate a second signal during interruption (preserving `backup-stopped` with a recovery hint), and avoid stalling parallel worker cleanup during helper cancellation.
- `backup-remote`: preserve inherited signal ignores during remote commands and escalate a second signal to `SIGKILL` on `rclone`.
- `stack-deployment`: preserve inherited `SIG_IGN` during deployment signal handling, coordinate cross-stack link-network creation and unused-network cleanup with an interruptible host-wide lock, and reject a symlinked `locks` directory.
- `service-management`: handle direct `SIGHUP` and editor termination without orphaning during `holo docker override`, preserve inherited `SIG_IGN`, and ignore whitespace-only `VISUAL`/`EDITOR`.
- `terminal-ui`: handle external `SIGINT`/`SIGQUIT` cleanly with terminal restoration, protect `handoff()` from background panic hooks, escalate a third Ctrl-C to `SIGKILL` on Docker deployments, restart after self-update even if a post-update step fails, pause/reap background probes, keep Backups summary errors on one line, and fix command-palette `Ctrl-U`/navigation and output throughput.

## Impact

- Crates updated: `holo-sys`, `holo-backup`, `holo-docker`, `holo-tui`.
- Tests: unit tests in `holo-sys`, `holo-backup`, `holo-docker`, and `holo-tui`, plus end-to-end tests in `crates/holo/tests/cli.rs` and `crates/holo/tests/backup.rs`.
- Docs: update `docs/upgrade-notes.md`, `docs/tui.md`, `docs/deploy.md`, `docs/backup.md`, `docs/services.md`, and `AGENTS.md` for `locks/networks.lock`.
