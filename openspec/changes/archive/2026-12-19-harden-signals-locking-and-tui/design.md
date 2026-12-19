# Design

## Context

This change hardens signal handling, child process reaping, cross-stack Docker network locking, and TUI terminal/thread safety across `holo-sys`, `holo-backup`, `holo-docker`, and `holo-tui`. See `proposal.md` for motivation and `specs/` for observable behavior.

## Goals / Non-Goals

**Goals:**
- Preserve inherited `SIG_IGN` across every signal-handling scope without breaking signal cleanup when `/proc/self/status` is unavailable.
- Eliminate mutex-held-across-blocking-I/O and leaked-PID hazards in `holo-docker` and `holo-backup`.
- Give `holo-backup` proper `ConditionalDefaults` restoration and second-signal escalation (with a recovery hint for `backup-stopped`).
- Coordinate cross-stack link-network creation and unused-network cleanup with an interruptible lock so concurrent `up`/`down` commands cannot break each other or hang on Ctrl-C.
- Make `holo-tui` resilient to external `SIGINT`/`SIGQUIT`, background panics during `handoff()`, hung deployments, partial post-self-update failures, orphaned background probes, and palette/summary/throughput defects.

**Non-Goals:**
- Refactoring `holo-docker` crate boundaries or deduplicating `git`/`xdg`/`FileLock` (`refactor-workspace-modularity-and-dry`).
- Fixing YAML parser, backup restore staging, or host diagnostics bugs (`fix-correctness-and-edge-cases`).

## Decisions

### 1. Shared `unignored` signal helper and non-blocking shared lock (`crates/holo-sys/src/{signals,lock}.rs`)
- Expose `pub enum SignalFilter { Known(Vec<i32>), Unknown }` and `pub fn unignored(signals: &[i32]) -> SignalFilter` in `crates/holo-sys/src/signals.rs`, reading `/proc/self/status` `SigIgn`:
  - When `/proc/self/status` is readable, return `SignalFilter::Known(filtered)` containing only signals whose bit is not set in `SigIgn`.
  - When `/proc/self/status` cannot be read (e.g., a chroot or container without `/proc`), return `SignalFilter::Unknown`.
  - Callers choose the safe fallback for `Unknown`: deploy (`holo-docker/src/interrupt.rs`) and backup (`holo-backup/src/signals.rs`) register all requested signals (matching current behavior so Ctrl-C still cleans up files and restarts stopped containers), while foreground-child handling (`ConditionalDefaults::foreground_with_status` / `overrides.rs`) stays conservative.
- Add `pub fn try_lock_shared(file: &File) -> io::Result<bool>` in `crates/holo-sys/src/lock.rs` (wrapping `File::try_lock_shared` alongside existing `try_lock`).

### 2. `holo-backup` signal escalation & non-blocking cancellation (`crates/holo-backup/src/signals.rs`)
- Resolve `[SIGINT, SIGTERM, SIGHUP]` through `holo_sys::signals::unignored()` (falling back to all three on `Unknown`) and register `ConditionalDefaults` (suppressing while `Interrupt` is live and restoring on drop).
- Keep the signal worker looping over `signals.forever()`:
  - First signal: set `cancelled`, send signal to `rclone` process group, and cancel helpers.
  - Second signal: force-kill `rclone` (`Signal::KILL`), force-kill helper process groups (`Signal::KILL`), emit a non-blocking stderr line — including a hint to rerun `holo backup create` or `holo restore` if stopped containers remain in `backup-stopped` (using `holo_log::error_line` + non-blocking write) — and call `signal_hook::low_level::exit(130)` (matching `backup/spec.md` and `backup-remote/spec.md` exit code 130 across `SIGINT`, `SIGTERM`, and `SIGHUP`).
- In `cancel_helpers`: copy `(name, pid)` pairs while holding `state.children.lock()`, drop the lock, run `docker kill <name>` for each, then re-acquire the lock only to check whether `name` is still tracked before calling `kill_group(pid, Signal::KILL)` (preserving `wait_exited_nowait` PID safety), and issue one follow-up `docker kill <name>` if the CLI client was killed while starting the container.

### 3. `holo-docker` signal, child-reaping, and editor lifecycle (`crates/holo-docker/src/{interrupt,exec,overrides}.rs`)
- **`interrupt.rs`**: Resolve `SIGNALS` through `holo_sys::signals::unignored()` (falling back to all three on `Unknown`) and store `Vec<(Signal, UnixStream)>` in `Session::notifications`. In `Interrupt::wait()`, the child has already exited via `wait_exited_nowait(&child)` before locking `session.state`; drop `state` immediately after clearing `state.group = None` and before final `child.wait()` so the mutex strictly guards `state`.
- **`exec.rs::Cmd::output_or_message`**: Drain `stdout` and `stderr` concurrently using `std::thread::scope` (keeping cognitive complexity low) and reap via `self.interrupt.wait(child)` so `State::group` is always cleared under `wait_exited_nowait`.
- **`overrides.rs`**:
  - Trim `$VISUAL`/`$EDITOR` via `.trim()` and skip whitespace-only values.
  - Keep the exact `sh -c '{editor} "$1"'` command line untouched so all shell syntax (such as `FOO=1 vim`, `command vim`, or compound commands) and foreground terminal job control continue to work identically.
  - Filter `[SIGINT, SIGQUIT, SIGHUP, SIGTERM]` through `unignored()` in `EditorSignals::new` (on `Unknown`, register `SIGTERM`/`SIGHUP` safely without overriding conservative foreground interrupt handling).
  - Check **both** `self.terminate` and `self.hangup` in `EditorSignals::wait()`, forwarding `Signal::TERM` (or `Signal::HUP` on hangup) to both `sh`'s direct child processes (discovered via `/proc/<pid>/task/<pid>/children`, falling back to scanning `/proc/*/stat` for `ppid == sh_pid`) and `sh` itself so `dash` does not leave `vim`/`nano` orphaned.

### 4. Interruptible cross-stack network-lifecycle lock (`crates/holo-docker/src/{lock,deploy,cleanup,lib}.rs`)
- Add `NetworksLock` in `crates/holo-docker/src/lock.rs` backed by `<config_dir>/locks/networks.lock` (mode `0600` via `holo_sys::lock::open_lock`).
- Verify in `ensure_locks_dir` that an existing `<config_dir>/locks` is a real directory (`fs::symlink_metadata(dir)?.file_type().is_dir()`), refusing symlinks.
- Acquire `NetworksLock::shared(config, interrupt)` in `Deployment::up` from `ensure_networks` through `up -d` using a short-sleep `holo_sys::lock::try_lock_shared` loop that calls `interrupt.check()?` on each iteration so the first Ctrl-C cancels a waiting `up` cleanly instead of blocking inside `flock`. Drop it after `up -d` finishes.
- In `cleanup::remove_unused`, call `NetworksLock::try_exclusive(config)`: if `None` (another stack deploy is in flight), log a debug note and skip network removal rather than racing.
- Make `ensure_networks` treat concurrent `docker network create` races idempotently: if `create` fails, re-check `docker network ls` before returning an error.

### 5. `holo-tui` terminal safety, background probes, and UI fixes (`crates/holo-tui/src/{terminal,runner,refresh,backups,state,screen,dialogs,output,lib}.rs`)
- **Signals (`terminal.rs`)**: Register `SIGHUP`, `SIGTERM`, and unignored `SIGINT`/`SIGQUIT` (via `unignored()`, falling back to registering them on `Unknown` while the TUI owns the screen) into atomic flags checked in `check_session()`, suppressing `default_interrupts` while the TUI screen is open so external `SIGINT`/`SIGQUIT` exits cleanly through `with_screen()` -> `leave_screen()` + `Runner::drop()`. Keep `default_interrupts` suppressed during `run_in_terminal()` so foreground children receive terminal `SIGINT`/`SIGQUIT` directly.
- **Panic hook (`terminal.rs`)**: Track `static SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false)`. Set `true` only after screen setup succeeds; clear before `handoff()`'s `leave_screen()` and on `ScreenGuard::drop`. In the panic hook, restore terminal state only when `SCREEN_ACTIVE.swap(false, Ordering::SeqCst)` is `true`.
- **3-stage interrupt (`runner.rs`, `lib.rs`)**: Replace `interrupted: bool` with `enum InterruptStage { None, Soft, Hard }` (`None -> SIGINT -> Soft`, `Soft -> SIGTERM (docker_deployment) / SIGKILL (other) -> Hard`, `Hard -> SIGKILL`). Update footer hint on `Soft` for deployments to indicate another Ctrl-C force-kills.
- **Self-update restart (`terminal.rs`)**: Record `/proc/self/exe` `(dev, ino)` at TUI startup; after `Destination::Restart`, call `restart_tui(program)` whenever `status.is_ok_and(|s| s.success())` OR `fs::metadata(program)` (following symlinks so symlinked `holo` installs compare the real target binary, matching `/proc/self/exe`) has a different `(dev, ino)` (handling deleted-inode replacement even when a post-handoff step exited 1).
- **Background probes (`refresh.rs`, `backups.rs`)**: Add a pause/resume flag (plus `Ordering::Release`/`Acquire` on `show_backups`) around `handoff()`, and track active `docker`/`rclone`/`systemctl` child process groups in a small shared cancel handle so `Drop` and `restart_tui()` kill and reap any in-flight probe instead of orphaning it.
- **UI polish**: Replace `clean(...)` with `one_line(...)` in `screen.rs` backup summaries; reuse `editing(app)` in `state.rs::accepts_key()` for `Ctrl-U`; make `form::edit_text` return `bool` and reset `palette.selection` only on change; return `more_pending: bool` from `Runner::poll_output` so `interact()` uses `Duration::from_millis(1)` instead of `EVENT_WAIT` when draining bursts; clamp `Confirm` scroll to wrapped height; keep `Output::top == None` when scrolling downward at the bottom; switch unchecked `u16` subtractions in `dialogs.rs` to `saturating_sub`.

## Risks / Trade-offs

- [Signalling `sh`'s direct children via `/proc` requires `/proc` to be mounted] → On Linux (holo's supported platform), `/proc/<pid>/task/<pid>/children` (with `/proc/*/stat` fallback) finds child editors without modifying the shell command or breaking TTY foreground job control; if `/proc` is absent, forwarding still signals `sh` itself.
- [A second Ctrl-C during stop-per-app backup leaves containers stopped until the next run] → Intentional escape hatch against a wedged `docker start`/`docker kill`; `backup-stopped` stays intact and the recovery hint directs the user to rerun `holo backup create` or `holo restore`.
- [Skipping `cleanup::remove_unused` when `networks.lock` is busy leaves an unused link network until the next deploy/down] → Safe and intentional; the next `up`/`down` reclaims it once no other deploy is in flight.
- [Killing background probe children on TUI exit adds brief cleanup latency] → `docker ps`/`rclone lsjson`/`systemctl` are read-only and exit immediately on `SIGKILL`, keeping teardown instantaneous.
