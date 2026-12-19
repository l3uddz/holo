# Tasks

## 1. Shared signal and lock primitives

- [x] 1.1 `feat(sys): add unignored signal filter and try_lock_shared` — Expose `holo_sys::signals::unignored(signals: &[i32]) -> SignalFilter` (distinguishing `Known` vs `Unknown` when `/proc/self/status` is unreadable) and `holo_sys::lock::try_lock_shared` in `crates/holo-sys`. Verify with unit tests in `signals.rs` and `lock.rs`.

## 2. Backup signal escalation and non-blocking helper cancellation

- [x] 2.1 `fix(backup): restore signal defaults and escalate second signal` — Resolve `[SIGINT, SIGTERM, SIGHUP]` through `unignored()` (fallback to all on `Unknown`), register `ConditionalDefaults`, and loop in the signal worker so a second signal force-kills `rclone`/helpers, prints a `backup-stopped` recovery hint if needed, and exits with `130`; update `docs/backup.md`. Verify with unit tests and `crates/holo/tests/backup.rs`.
- [x] 2.2 `fix(backup): unlock helper state during docker kill` — Copy `(name, pid)` pairs and drop `state.children` before blocking `docker kill` calls in `crates/holo-backup/src/signals.rs::cancel_helpers`, re-acquiring only for PID-safe `kill_group`, and retry `docker kill` once after killing a starting client. Verify with unit tests in `signals.rs`.

## 3. Docker signal, reaping, editor, and cross-stack network locking

- [x] 3.1 `fix(docker): preserve SIG_IGN and reap output_or_message safely` — Resolve `SIGNALS` through `unignored()` in `crates/holo-docker/src/interrupt.rs` (fallback to all on `Unknown`), drop `session.state` before final `child.wait()`, and make `Cmd::output_or_message` in `exec.rs` drain stdout/stderr concurrently and reap via `self.interrupt.wait()`. Verify with unit tests in `interrupt.rs`, `exec.rs`, and `crates/holo/tests/cli.rs`.
- [x] 3.2 `fix(docker): handle SIGHUP/SIGTERM without orphaning editors` — Trim whitespace-only `VISUAL`/`EDITOR`, filter `EditorSignals::new` through `unignored()`, check both `terminate` and `hangup` in `EditorSignals::wait()`, keep `sh -c '{editor} "$1"'` unchanged (preserving `FOO=1 vim` and foreground TTY control) while signalling `sh`'s child processes via `/proc` alongside `sh` (`crates/holo-docker/src/overrides.rs`), and update `docs/services.md`. Verify with unit tests and `crates/holo/tests/cli.rs`.
- [x] 3.3 `fix(docker): coordinate link networks with networks.lock` — Add `NetworksLock` (`locks/networks.lock`), reject symlinked `locks/` in `ensure_locks_dir` (`crates/holo-docker/src/lock.rs`), acquire shared lock via interruptible `try_lock_shared` loop during `up` (`ensure_networks` through `up -d`), take non-blocking exclusive lock in `cleanup::remove_unused`, handle `docker network create` races idempotently, and update `docs/deploy.md`, `docs/upgrade-notes.md`, and `AGENTS.md`. Verify with unit tests and `crates/holo/tests/cli.rs`.

## 4. TUI terminal safety, background probes, and UI responsiveness

- [x] 4.1 `fix(tui): restore terminal on SIGINT/SIGQUIT and guard panics` — Catch unignored `SIGINT`/`SIGQUIT` into shutdown flags checked in `check_session()`, guard global panic-hook teardown with `SCREEN_ACTIVE` and an RAII `ScreenGuard`, and restart after `Destination::Restart` whenever `fs::metadata(program)` `(dev, ino)` changed on disk (`crates/holo-tui/src/terminal.rs`). Verify with unit tests in `crates/holo-tui`.
- [x] 4.2 `fix(tui): add third Ctrl-C SIGKILL and stop background probes` — Replace `Runner::interrupted: bool` with 3-state `InterruptStage` (`runner.rs`, `lib.rs`), pause `Refresh` during `handoff()`, track and stop background `docker`/`rclone`/`systemctl` probe child groups on drop/`exec` (`refresh.rs`, `backups.rs`), and update `docs/tui.md`. Verify with unit tests in `runner.rs`, `refresh.rs`, and `backups.rs`.
- [x] 4.3 `fix(tui): fix backup summaries, palette keys, and output drain` — Use `one_line` in `screen.rs` backup summaries, allow `Ctrl-U` and keep selection on unhandled keys in `state.rs` command palette, drain `BATCH_SIZE` output bursts with 1ms poll wait (`runner.rs`, `lib.rs`), clamp `Confirm` scroll, preserve follow mode on downward scroll (`output.rs`), and use `saturating_sub` in `dialogs.rs`. Verify with `ratatui` backend unit tests in `crates/holo-tui`.

## 5. Verification

- [x] 5.1 `docs(specs): sync signals, locking, and TUI specs` — Sync delta specs into `openspec/specs/`, run `openspec validate --all --strict`, and run `mise run ci`.
