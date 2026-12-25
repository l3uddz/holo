# Tasks

## 1. Backup Restic and rclone hygiene

- [x] 1.1 `fix(backup): pass --b2-hard-delete on the rclone helper bridge`
  - Update `build_serve_command` in `crates/holo-backup/src/bridge.rs` to pass `["serve", "restic", "--stdio", "--b2-hard-delete", rclone_repo_path]` unconditionally (matching Restic's default `rclone.args`).
  - Update the unit test in `crates/holo-backup/src/bridge.rs`, and update the fake `rclone` bridge interception test in `crates/holo/tests/backup.rs` to detect bridge spawns via `/proc/$PPID/comm = holo` instead of argument count while asserting `--b2-hard-delete` is passed.
  - Verify with `cargo test -p holo-backup bridge && cargo test -p holo --test backup`.

- [x] 1.2 `feat(backup): set host restic TMPDIR and clean stale caches`
  - Add `with_temp_dir(path)` and `with_no_cache()` builder options on `Restic` in `crates/holo-backup/src/restic.rs`, and pass `--retry-lock 30s` in `Restic::check`.
  - Use `with_temp_dir(repo::temp_dir())` on real (non-dry-run) locked host-side commands (`backup create`, `upload`, `prune`, `verify`, `rm`, real `restore` in `run/mod.rs`, `remote.rs`, `inspect.rs`, and `restore.rs`), creating a per-invocation mode-`0700` `host-*` subdirectory as child-only `TMPDIR` while keeping password files in `PasswordDir` outside it.
  - Use `with_no_cache()` (with `temp_dir = None`) throughout all dry-run paths (`backup create --dry-run`, `backup prune --dry-run`, `restore --dry-run`), including preflight reads, so dry runs never open `.holo-cache.lock`, never create or refresh `RESTIC_CACHE_DIR`, and never create `restic-tmp`.
  - Add uniform non-blocking cache locking via `holo_sys::lock::FileLock` on `<cache_dir>/.holo-cache.lock`: every cache-using host `Restic` call takes `try_shared` (falling back to `--no-cache` on contention or unsafe/unopenable locks); add `#[serde(default)] pub no_cache: bool` to `BackupPayload` in `crates/holo-backup/src/restic_helper.rs` and use the same non-blocking `acquire_cache_guard` in `crates/holo-backup/src/helper.rs` (propagating `--no-cache` on contention or lock error so helper backups never block stop-mode containers or fail on unusable locks).
  - Add best-effort `Restic::cleanup_cache` (`restic cache --cleanup --no-size` under non-blocking `try_exclusive` on `.holo-cache.lock`) invoked once after real locked `backup create`, `upload`, `prune`, `verify`, and `rm` succeed without interruption. Warn (sanitized) on non-zero exit OR non-empty stderr (even on exit `0`) without failing the command, and ignore late signals at debug level.
  - Add unit tests in `restic.rs` and `restic_helper.rs`, and end-to-end tests in `crates/holo/tests/backup.rs` covering: child `TMPDIR` creation/cleanup with both present and absent `XDG_RUNTIME_DIR`; password file separation; dry runs leaving absent cache/tmp absent, stale cache timestamps/contents unchanged, and `.holo-cache.lock` absent; unlocked `ls`/`show` not creating `restic-tmp` or deleting caches; stale cache removal on `backup create`/`prune`; partial removal stderr warning on exit `0`; `--no-cache` fallback under exclusive lock contention and symlinked `.holo-cache.lock` for both readers and containerized helper backups; and cleanup skipping under shared lock contention.
  - Verify with `cargo test -p holo-backup && cargo test -p holo --test backup`.

## 2. Scheduled verification preferences, state, execution, and Pushover notifications

- [x] 2.1 `feat(config): add backup_verify_days and backup_verify_data keys`
  - Add `Key::BackupVerifyDays` (`backup_verify_days`, `HOLO_BACKUP_VERIFY_DAYS`, default `7`, range `0..=365`) and `Key::BackupVerifyData` (`backup_verify_data`, `HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`, accepting `off`, `all`, `rotate/<2..=256>`, `<p>%` in `(0, 100]`, and positive `<n><K|M|G|T>` within signed 64-bit bytes) in `crates/holo-config/src/key.rs` using small validation helpers under cognitive complexity 10.
  - Update default-export assertions in `crates/holo-config/src/lib.rs` and `crates/holo/tests/cli.rs`, and add unit and CLI tests covering valid/invalid values (including `-- -1`), defaults, and `HOLO_*` exports.
  - Verify with `cargo test -p holo-config && cargo test -p holo --test cli`.

- [x] 2.2 `feat(backup): add verification state, signals, and notification support`
  - Extend `RepoConfig` (`cat config --no-lock`) in `crates/holo-backup/src/restic.rs` with `id: String` via `repo_config` (keeping `repo_version` as a thin wrapper).
  - Add `Operation::BackupVerify` and `Interrupt::finish_verify` in `crates/holo-backup/src/signals.rs` (`after_backup() == true`, message `"verification interrupted; the backup run was saved"`).
  - Add `VerifyState { repo_id, last_date, next_slice, slice_total }` and optional `local_verify`/`remote_verify` fields on `HostState` in `crates/holo-backup/src/run/state.rs`. Update `save_host_healthy` to mutate `run`/`stacks`/`apps` in place without erasing verify fields, and add `read_verify`/`save_verify` updating only the target slot in place (warning on write error without failing).
  - Update `crates/holo-backup/src/schedule.rs` (`show` and `note_old_schedule`) to emit the stderr reinstall note for pre-`--scheduled` unit files when `backup_notify == "pushover"` OR `backup_verify_days >= 1`.
  - Update `crates/holo-backup/src/notify.rs` to record verify outcomes (`slice <n>/<t>`, `structure only`, `all data`, `<p>% data`, `<n><K|M|G|T> data`) in the fixed `tail`, omit `<b>Verify</b>` when no check completed, and report `"the run was saved; verification was interrupted"` on verification interrupts while keeping earlier completed passes.
  - Add unit tests in `restic.rs`, `state.rs`, `signals.rs`, `schedule.rs`, and `notify.rs`.
  - Verify with `cargo test -p holo-backup`.

- [x] 2.3 `feat(backup): run periodic integrity checks during scheduled backups`
  - Add `crates/holo-backup/src/run/verify.rs` to parse `backup_verify_days` and `backup_verify_data`, read each active repository's ID via `restic.repo_config`, evaluate due status in `timezone` (or UTC) via `jiff` (`elapsed >= days`, `elapsed < -1`, or missing/changed `repo_id` due; `elapsed == -1` tolerated), handle slice rotation/wrap/reset and non-rotating pass state preservation, run `restic check --retry-lock 30s` on each due active repo after clean `--scheduled` backup + maintenance (continuing to remote if local fails, stopping immediately on cancellation via `finish_verify`), treat non-cancelled `repo_config` failures as verification failure, and exit `1` if any check fails.
  - Wire validation and execution into `crates/holo-backup/src/run/mod.rs`, loading `timezone` and calling `check_state_path` for scheduled verification only when `backup_verify_days >= 1`, and keeping manual `holo backup create` and `holo backup verify` from modifying scheduled verification state.
  - Add unit tests in `verify.rs` and end-to-end tests in `crates/holo/tests/backup.rs` covering: first-run check; consecutive healthy direct-to-remote scheduled + manual runs preserving verify state; within-interval skip; calendar-day weekly rollover across jitter; future-date self-healing vs 1-day tolerance; slice rotation/wrap-around and `slice_total` reset; changing only the remote `repo_id` while local remains within its interval; failure retry without state advancement; local+remote dual checks; all `backup_verify_data` modes; manual-run and manual-verify non-mutation; signal interruption during verification (exit 130 + Pushover + preserved state); old-schedule stderr note with and without Pushover; disabled local-only unloadable-timezone pass vs enabled failure; and Pushover `<b>Verify</b>` formatting including 60-app passing truncation with nonzero removal.
  - Verify with `cargo test --workspace`.

## 3. Documentation and agent guide

- [x] 3.1 `docs(backup): document scheduled verification and Restic hygiene`
  - Update `docs/backup.md` (scheduled verification cadence, `backup_verify_days`, `backup_verify_data` with accurate Restic read/coverage semantics, Pushover `Verify` line, lock-coordinated cache cleanup, dry-run `--no-cache`, host-side `TMPDIR`, `--retry-lock 30s`, and `--b2-hard-delete`).
  - Update `docs/configuration.md` (preference table entries for `backup_verify_days` and `backup_verify_data`).
  - Update `docs/upgrade-notes.md` (older pre-`--scheduled` schedules needing reinstall, first-run verification, and `backup_verify_days` / `backup_verify_data` tuning and rollback).
  - Update `crates/holo-agent/topics/backup.md` (mentioning `backup_verify_days` and `backup_verify_data`) and `AGENTS.md` (recording `run/verify.rs` and updated `backup-state.toml` contents).
  - Verify with `mise run docs && mise run links && typos` and `cargo test -p holo`.

## 4. Final validation

- [x] 4.1 Run `openspec validate --all --strict` and `mise run ci` (verification only, no file edits or commit).

## Workflow follow-up

- Sync delta specs into `openspec/specs/` and archive `backup-hygiene-and-scheduled-verify` after implementation and review pass.
- Verify the archived result with `openspec validate --all --strict`.
