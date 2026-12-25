# Design

## Context

See [proposal.md](proposal.md) for motivation and requirements.

Today:
- `crates/holo-backup/src/bridge.rs` starts `rclone serve restic --stdio <repo>` without `--b2-hard-delete`, while host-side `restic` uses Restic's own default `serve restic --stdio --b2-hard-delete`.
- `crates/holo-backup/src/restic_helper.rs` sets `TMPDIR` to disk-backed `$XDG_CACHE_HOME/holo/restic-tmp` inside `holo-helper`, but host-side `crates/holo-backup/src/restic.rs` (`isolate_env`) leaves `TMPDIR` unset so `restic prune`, `restic copy`, and `restic backup` write 64 MiB temporary packs into `/tmp`.
- `crates/holo-backup/src/restic.rs` sets `RESTIC_CACHE_DIR` to `$XDG_CACHE_HOME/holo/restic` (via `repo::cache_dir()`) and never cleans stale cache directories older than 30 days. Dry runs also leave caching enabled, which creates cache entries and refreshes stale cache timestamps.
- `crates/holo-backup/src/schedule.rs` installs a single systemd user timer running `holo backup create --scheduled`, which runs backup, upload, retention, and prune, and sends Pushover notifications via `crates/holo-backup/src/notify.rs`, but never runs `restic check`. Older pre-v0.17.0 unit files run plain `holo backup create`, and `note_old_schedule` currently checks only `backup_notify == "pushover"`.
- `<config_dir>/backup-state.toml` (`crates/holo-backup/src/run/state.rs`) already persists mode-`0600` non-secret per-host backup state and write-ahead `prune_pending` flags, and is already protected by restore checks. However, `save_host_healthy` currently inserts a brand-new `HostState` rather than updating fields in place.

## Goals / Non-Goals

**Goals:**
- Align the host-side `rclone` bridge arguments with Restic's default (`--b2-hard-delete`) unconditionally.
- Route temporary pack files of real (non-dry-run) locked host-side `restic` commands into ephemeral mode-`0700` subdirectories under `repo::temp_dir()` (`TMPDIR` on child `restic` processes only) while keeping password files in `PasswordDir` outside `TMPDIR` and keeping dry runs and unlocked readers from creating `restic-tmp`.
- Clean stale Restic cache directories (>30 days old, including abandoned `restic-check-cache-*` directories) automatically via lock-coordinated `restic cache --cleanup --no-size`, without racing with concurrent unlocked readers or containerized helpers, and keep dry runs completely isolated from the persistent cache via `--no-cache`.
- Run periodic `restic check` verification inside the existing single scheduled backup (`holo backup create --scheduled`), keyed by Restic repository ID in `backup-state.toml`, handling interruption cleanly (exit `130`), warning on pre-`--scheduled` unit files, and summarizing outcomes in Pushover notifications.

**Non-Goals:**
- Introducing a new crate, a second systemd timer, or new CLI subcommands.
- Running automatic verification on manual `holo backup create` or `--dry-run`, or updating scheduled verification state from manual `holo backup verify`.
- Disabling persistent caching unconditionally on ordinary unlocked readers (`ls`, `show`, TUI refresh), which would cause severe remote latency regressions on backends such as Google Drive, R2, and B2.
- Sweeping sibling directories inside `restic-tmp` (avoiding cross-config races when multiple `HOLO_CONFIG` files share `$XDG_CACHE_HOME`).

## Decisions

### 1. Crate and module ownership

No new crate is needed. Responsibilities stay in existing crates, with every production function kept below cognitive complexity 10:
- `crates/holo-config/src/key.rs`: Define and validate `Key::BackupVerifyDays` (`backup_verify_days`, `HOLO_BACKUP_VERIFY_DAYS`, default `7`) and `Key::BackupVerifyData` (`backup_verify_data`, `HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`), using small validation helpers.
- `crates/holo-backup/src/bridge.rs`: Add `--b2-hard-delete` unconditionally to `build_serve_command`.
- `crates/holo-backup/src/restic.rs`:
  - Add optional `temp_dir: Option<PathBuf>` and `no_cache: bool` builder options on `Restic`:
    - `with_temp_dir(path)` creates a per-invocation mode-`0700` `TempDir` inside `path` for child-only `TMPDIR` on real locked host-side commands.
    - `with_no_cache()` passes `--no-cache` on every invocation without touching `RESTIC_CACHE_DIR` or `.holo-cache.lock` (used on all dry-run paths).
  - Extend `RepoConfig` (`cat config --no-lock`) to parse `id: String` alongside `version: u32` via `repo_config` (keeping `repo_version` as a thin wrapper for existing callers in `repo.rs`).
  - Add non-blocking `acquire_cache_guard` and best-effort `cleanup_cache` using `holo_sys::lock::FileLock` on `<cache_dir>/.holo-cache.lock`.
  - Pass `--retry-lock 30s` on `Restic::check`.
- `crates/holo-backup/src/helper.rs` and `crates/holo-backup/src/restic_helper.rs`:
  - Add `#[serde(default)] pub no_cache: bool` to `BackupPayload` and pass `--no-cache` in `build_backup_command_with` when true.
  - In `helper.rs`, call `restic.acquire_cache_guard()` (non-blocking shared lock) across the containerized `restic backup`; if the lock is contended or cannot be opened safely, set `payload.no_cache = true` (zero blocking, zero stop-mode downtime extension, and never fails the app backup).
- `crates/holo-backup/src/signals.rs`: Add `Operation::BackupVerify` and `Interrupt::finish_verify` with `after_backup() == true` and message `"verification interrupted; the backup run was saved"`.
- `crates/holo-backup/src/run/state.rs`:
  - Add `VerifyState { repo_id: Option<String>, last_date: Option<String>, next_slice: Option<u16>, slice_total: Option<u16> }`.
  - Extend `HostState` with `#[serde(default)] pub local_verify: Option<VerifyState>` and `#[serde(default)] pub remote_verify: Option<VerifyState>`.
  - Update `save_host_healthy` to mutate ONLY `run`, `stacks`, and `apps` on `state.hosts.entry(host.to_owned()).or_default()`, preserving `local_verify`, `remote_verify`, other hosts, and both prune flags.
  - Add `read_verify` and `save_verify`, updating ONLY the target repository's verify slot in place while preserving `run`, `stacks`, `apps`, the sibling verify slot, other hosts, and both prune flags; failed writes log a sanitized warning without failing the backup.
- `crates/holo-backup/src/run/verify.rs` (new submodule under `run/`): Parse verification preferences, read each active repository's ID via `restic.repo_config` (keeping `repo.rs` and `run/maintenance.rs` untouched and reserving `finish_verify` strictly for post-maintenance verification), evaluate calendar-day due checks via `jiff`, compute slice/flags, run `restic check` for each due active repository, prioritize cancellation (`finish_verify`), persist state only on success, and record outcomes on `notify::Summary`.
- `crates/holo-backup/src/run/mod.rs`: Validate verification preferences on `--scheduled` runs (loading `timezone` and calling `check_state_path` only when `backup_verify_days >= 1`), attach `with_no_cache()` (and `temp_dir = None`) on `run_dry_run`, attach `with_temp_dir(repo::temp_dir())` on real `backup create`, invoke `run::verify` after clean backup + maintenance, and call best-effort `restic.cleanup_cache(config, interrupt)` once after a successful non-dry-run `backup create`.
- `crates/holo-backup/src/schedule.rs`: Extend `show` and `note_old_schedule` so a pre-`--scheduled` unit file emits the stderr reinstall note whenever `backup_notify == "pushover"` OR `backup_verify_days >= 1` (naming notifications, automatic verification, or both).
- `crates/holo-backup/src/notify.rs`: Add `verify: Vec<VerifyOutcome>` and `verify_interrupted: bool` to `Summary`, format `<b>Verify</b>` in the fixed summary tail with explicit labels for every mode, and report `"the run was saved; verification was interrupted"` in `interrupted()` when interrupted during verification.
- `crates/holo-backup/src/remote.rs`, `inspect.rs`, and `restore.rs`:
  - Real (non-dry-run) locked commands (`upload`, `verify_cmd`, `prune_cmd`, `rm`, real `restore`) prepare `repo::temp_dir()` and attach `with_temp_dir(...)`.
  - Dry runs (`prune --dry-run` in `remote.rs`, `restore --dry-run` in `restore.rs`, `backup create --dry-run` in `run/mod.rs`) use `with_no_cache()` and `temp_dir = None` throughout (including preflight reads).
  - Ordinary unlocked readers (`ls_cmd`, `show`, `overview`) keep persistent caching (`no_cache = false`, `temp_dir = None`) with shared cache lock coordination.
  - Real locked `upload`, `verify_cmd`, `prune_cmd`, and `rm` call best-effort `restic.cleanup_cache(config, interrupt)` once on success when `!interrupt.cancelled()`.

### 2. Unconditional `--b2-hard-delete` in the rclone bridge

- **Choice**: Pass `["serve", "restic", "--stdio", "--b2-hard-delete", rclone_repo_path]` unconditionally in `bridge::build_serve_command`.
- **Rationale**: Matches Restic's own `internal/backend/rclone/config.go` default. `rclone` treats `--b2-hard-delete` as a backend-specific flag that is a no-op on non-B2 remotes (Cloudflare R2, S3, Google Drive, SFTP, alias). Avoiding remote-type probing keeps the bridge simpler, avoids extra `rclone config` calls, and handles wrapped remotes (`alias`/`crypt` over B2).
- **Test impact**: An existing test in `crates/holo/tests/backup.rs` currently intercepts `bridge::with_bridge` by checking `$# -eq 4` against host `restic`'s 5 args (`--b2-hard-delete`). Update that test to distinguish bridge spawns via `/proc/$PPID/comm = holo` (the pattern already used elsewhere in `backup.rs`).

### 3. Disk-backed per-invocation `TMPDIR` on real locked host-side `restic` commands

- **Choice**: Attach `temp_dir: Option<PathBuf>` to `Restic` via `with_temp_dir(path)`. Only real (non-dry-run) locked commands (`backup create`, `upload`, `prune`, `verify`, `rm`, and real `restore`) prepare `repo::temp_dir()` (`$XDG_CACHE_HOME/holo/restic-tmp`, or `$HOME/.cache/holo/restic-tmp`, falling back to the system temp directory if neither is available) as a user-owned mode-`0700` directory via `ensure_private_dir` and pass it to `Restic`. Each host-side `restic` command creates an ephemeral mode-`0700` `host-*` `TempDir` inside that folder and sets `TMPDIR` on that child `Command` only, dropping and removing it when the child exits.
- **Dry runs and unlocked readers**: `backup create --dry-run`, `backup prune --dry-run`, `restore --dry-run`, `ls`, `show`, and TUI `overview` keep `temp_dir = None` and never create `restic-tmp`.
- **Password separation**: `PasswordDir::create()` continues to use `runtime_temp_dir` (`$XDG_RUNTIME_DIR` when available and owned by the current user, falling back to the system temp directory otherwise). Because `TMPDIR` is set only on the child `restic` `Command`, password files always stay outside the child `restic` `TMPDIR` subdirectory.

### 4. Lock-coordinated stale Restic cache cleanup and dry-run isolation

- **Choice**:
  - Coordinate persistent cache usage and stale cache cleanup through a symlink-safe mode-`0600` advisory lock (`holo_sys::lock::FileLock`, `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`) at `<cache_dir>/.holo-cache.lock`:
    - **Dry runs (`with_no_cache()`)**: `backup create --dry-run`, `backup prune --dry-run`, and `restore --dry-run` pass `--no-cache` on every Restic call (including preflight `cat config` and `snapshots`), never open `.holo-cache.lock`, never create `RESTIC_CACHE_DIR` or refresh stale cache timestamps, and never run `cleanup_cache`.
    - **Cache-using calls (uniform non-blocking guard)**: Every non-dry-run cache-using call — all host-side commands (`snapshots`, `stats`, `dump`, `ls`, `cat`, `repo_config`, `init`, `backup_staging_dir`, `copy`, `forget`, `prune`, `check`, `tag`, `rewrite`, `unlock`, `list_locks`) AND containerized `holo-helper` backups (`helper.rs` via `BackupPayload.no_cache`) — calls `Restic::acquire_cache_guard()`:
      - If `self.no_cache` is true, return `UseNoCache` immediately without touching the filesystem.
      - Inspect `cache_dir` with `symlink_metadata`:
        - Existing user-owned real directory: try non-blocking `FileLock::try_shared(&cache_dir.join(".holo-cache.lock"))`. If `Ok(Some(lock))`, hold `lock` for the command/container lifetime and use the persistent cache. If contended (`Ok(None)`) or unopenable (`Err(_)`, e.g. symlinked lock, read-only dir, or filesystem without `flock`), return `UseNoCache` (`--no-cache`, zero blocking, never fails the backup or reader).
        - Existing non-owned or symlink `cache_dir`, or inspection error other than `NotFound`: return `UseNoCache`.
        - `NotFound`: no stale (>30-day) directory can exist yet; use persistent cache without creating `.holo-cache.lock` (ordinary readers never create `restic-tmp` or run cleanup).
    - **Best-effort stale cache cleanup (`Restic::cleanup_cache`)**: Called once after a real (non-dry-run) locked backup command (`backup create`, `upload`, `prune`, `verify`, or `rm`) succeeds cleanly and `!interrupt.cancelled()` and `is_owned_dir(&self.cache_dir)` holds:
      - Acquires non-blocking `FileLock::try_exclusive(&self.cache_dir.join(".holo-cache.lock"))`. If busy (`Ok(None)`), skips cleanup with a `debug!` log.
      - Runs `restic cache --cleanup --no-size` (no `-r` or password file; removes `<64-hex>` repo caches and orphaned `restic-check-cache-*` directories older than 30 days; leaves `.holo-cache.lock` untouched).
      - Inspects **both** exit status and stderr: Restic's `cmd_cache.go` warns to stderr on individual unremovable files while still exiting `0`. If `!output.status.success()` OR `!output.stderr.trim_ascii().is_empty()`, log a sanitized `warn!` without failing the command.
      - If a signal arrives during this best-effort cleanup (after the main command already succeeded), log at `debug!` and return `()` so a late signal during 5 ms cache cleanup never turns a completed backup or upload into a misleading `"upload interrupted"` failure.
    - **Explicit exclusions**: `restore_host` always passes `--no-cache`; `restore`, dry runs, ordinary unlocked readers (`ls`, `ls --all`, `show`, TUI `overview`), failed commands, and post-signal `forget_cleanup` never run `cleanup_cache`.
- **Rationale**: Eliminates the cleanup-vs-reader and cleanup-vs-helper races with one uniform non-blocking mechanism, prevents dry runs from mutating or refreshing persistent caches, never extends stop-mode app downtime or fails app backups when `.holo-cache.lock` is unusable, surfaces partial removal warnings that Restic exits `0` on, and preserves fast cached listings for remote `ls`, `show`, and TUI refreshes.
- **Alternative considered**: Adding `--no-cache` unconditionally to all unlocked readers (`ls`, `show`, TUI refresh). Rejected because reading snapshots without a local cache forces per-snapshot remote HTTP GETs on every listing or TUI refresh (causing tens of seconds of latency on Google Drive and extra Class B requests on B2/R2).

### 5. Calendar-day cadence, repository identity, slices, and interruption

- **Choice**:
  - Default `backup_verify_days = 7` (calendar days in `timezone`, or UTC when unset) and `backup_verify_data = rotate/20`.
  - Load `timezone` and call `check_state_path` for scheduled verification ONLY when `args.scheduled && backup_verify_days >= 1` (remote retention validates `timezone` independently when `backup_remote` is set).
  - Runs only during `holo backup create --scheduled`, after backup creation and maintenance finish cleanly (`!done.app_failed && !maint_failed && !interrupt.cancelled()`). Manual `holo backup verify` does not read or update scheduled verification state.
  - For each active repository (`local` when `backup_keep_local >= 1`, `remote` when `backup_remote` is set), `run/verify.rs` reads the repository's Restic ID via `restic.repo_config(config, &repo_arg, Some(interrupt))`:
    - Keeping `repo_config` inside `run/verify.rs` avoids touching `repo.rs`, `BackupSetup`, `SyncOutcome`, or `run/maintenance.rs` and isolates `finish_verify` strictly to the post-maintenance verification phase.
    - If reading `repo_config` fails with a non-cancelled error (or returns `None` / empty ID), warn with the sanitized error, record verification as failed for that repository (leaving `VerifyState` unchanged), continue to `remote` if `local` failed, and exit `1`.
  - Due check uses `jiff::civil::Date` computed from the run's UTC timestamp (`manifest.time`) in the configured `TimeZone`:
    - A repository is due if its stored `VerifyState` is missing, its stored `repo_id` is missing or differs from the repository's current Restic `id`, its `last_date` is missing/invalid, `elapsed >= backup_verify_days`, OR `elapsed < -1` (more than 1 calendar day in the future — tolerates a 1-day step back from a `timezone` change while self-healing a wrongly ahead host clock on the next passing check).
  - Slice and state transitions on a passing check:
    - For `rotate/<t>`: if `stored.repo_id` matches current `repo_id`, `stored.slice_total == Some(t)`, and `stored.next_slice` is in `1..=t`, verify `next_slice/<t>`; otherwise reset and verify `1/<t>`. On exit `0`, save `repo_id = Some(current_id)`, `last_date = Some(run_date)`, `next_slice = Some(if slice >= t { 1 } else { slice + 1 })`, `slice_total = Some(t)`.
    - For non-rotating modes (`off`, `all`, `<p>%`, `<n><unit>`): on exit `0`, save `repo_id = Some(current_id)` and `last_date = Some(run_date)`, preserving existing `next_slice`/`slice_total` when `repo_id` matched or clearing them to `None` when `repo_id` changed.
    - If saving `backup-state.toml` fails after a passing check, log a sanitized warning without failing the backup.
  - Passes `--retry-lock 30s` to `restic check` (both manual `holo backup verify` and scheduled verification) so immediate post-prune checks tolerate brief remote lock-deletion propagation.
  - **Interruption precedence**: If `SIGINT`, `SIGTERM`, or handled `SIGHUP` arrives during `repo_config` or `restic check` inside `run/verify.rs` (`interrupt.cancelled()` or `err.is::<Cancelled>()`), stop remaining repo checks immediately, leave the interrupted repository's `VerifyState` unchanged, do NOT add a `failed` verify entry for it (retaining any already-completed earlier local pass), set `summary.verify_interrupted = true`, and return `interrupt.finish_verify(...)` so holo logs `"verification interrupted; the backup run was saved"` and exits `130`.
- **Restic data-reading semantics (documented accurately)**:
  - `off`: structural verification still reads repository metadata, indexes, snapshots, and tree blobs (uses backend metadata reads; runs no `--read-data*` pack checks).
  - `rotate/<t>`: Restic assigns packs deterministically by pack ID into `<t>` buckets (`1/<t>..=<t>/<t>`). Each check reads roughly `1/<t>` of packs (a small repository can have 0 or more packs in a given bucket), and a full `<t>`-check cycle covers every pack that remains present across the cycle.
  - `<n><K|M|G|T>`: Restic converts the requested byte target into a percentage of whole packs (reading at least 1 pack when packs exist), so `<n><unit>` is an approximate target rather than a hard byte ceiling.
- **Alternatives considered**:
  - Adding a second systemd timer (`holo-backup-verify.timer`): Rejected to keep one scheduled backup timer and avoid lock contention.
  - Plumbing repo IDs through `repo::ensure_initialized`, `BackupSetup`, `SyncOutcome`, and `run/maintenance.rs`: Rejected as unnecessary cross-module coupling when a single cached `cat config --no-lock` in `run/verify.rs` is tiny (~120 bytes) and cleanly isolates post-maintenance verification and its interruption handling.

### 6. Pushover summary format and secret safety

- **Choice**:
  - Record each completed repository check (`scope: Local | Remote`, `passed: bool`, `mode: String`) in `notify::Summary` using fixed mode labels:
    - `rotate/<t>` → `slice <n>/<t>`
    - `off` → `structure only`
    - `all` → `all data`
    - `<p>%` → `<p>% data`
    - `<n><K|M|G|T>` → `<n><K|M|G|T> data`
  - Format the `<b>Verify</b>` line in the fixed `tail` block (after `Cleanup`, before `Free in backup_dir`):
    - Single active repo (`backup_keep_local == 0` or `backup_remote` unset): `passed (<mode>)` or `failed (<mode>)`.
    - Both local and remote active: `local and remote passed (<mode>)` when both ran, passed, and shared `<mode>`; otherwise semicolon-separated `<scope> <passed|failed> (<mode>)` items (for example `local passed (slice 2/20); remote failed (slice 2/20)` or `local passed (slice 2/20)` if remote was interrupted or not due).
    - Omitted when no verification completed.
  - Any verification failure makes `holo backup create --scheduled` exit `1`, sending `Backup failed on <host>` at priority `1`. Interruption during verification exits `130` and sends `Backup interrupted on <host>` at priority `1` with status `"the run was saved; verification was interrupted"` (retaining any earlier completed pass in `<b>Verify</b>`).
- **Secret handling**:
  - `RESTIC_PASSWORD` travels only via ephemeral mode-`0600` files in `PasswordDir` (`$XDG_RUNTIME_DIR` when owned by the user, else system temp dir), never inside the child `restic` `TMPDIR`, CLI arguments, `backup-state.toml`, or Pushover messages.
  - `backup-state.toml` stores only non-secret Restic repository IDs (64-character hex IDs), calendar dates, and slice integers — never remote URLs, paths, or credentials.
  - All `restic check`, `restic cat config`, and `restic cache --cleanup` diagnostics pass through `restic::sanitize`; Pushover `Verify` text passes through `notify::escape` (masking registered secrets before HTML escaping) and never embeds raw subprocess stderr.

## Risks / Trade-offs

- **[First scheduled run takes slightly longer]** → On the first scheduled run after upgrading, verification runs immediately for slice `1/20` (roughly 5% of packs). Mitigation: runs after backup/maintenance completes; users on metered or slow backends can set `backup_verify_data off`, an approximate size target such as `500M`, or `backup_verify_days 0`.
- **[Weekly catch-up runs and unset `timezone`]** → If a weekly timer runs late (e.g. catch-up after downtime), the next scheduled weekly run can be 6 calendar days later and skip one check cycle. Also, when `timezone` is unset, systemd schedules in host local time while due dates use UTC, so runs near midnight UTC can shift by a day across DST changes. Mitigation: setting `timezone` aligns both the timer and due dates, and the following weekly tick runs the due check automatically.
- **[Manual `holo backup verify` lock wait]** → Adding `--retry-lock 30s` to `Restic::check` means `holo backup verify` now waits up to 30 seconds on a locked remote repository before holo reports the lock error (exit `1`; Restic exits `11`). Mitigation: 30 seconds is short enough for interactive use and resolves brief post-prune remote lock propagation flakes.
- **[Repeated backup/app failures defer scheduled verification]** → While an app or upload fails every run, scheduled verification is skipped. Mitigation: every failing scheduled run already exits `1` and sends a priority-1 `Backup failed` alert, and `last_date` remains stale so verification runs immediately on the first clean recovery run.

## Migration Plan

- Existing stacks deploy identically.
- Existing `backup-state.toml` files without `local_verify`/`remote_verify` deserialize cleanly with `#[serde(default)]`.
- Schedules created by holo 0.17.0 or newer already invoke `holo backup create --scheduled` and activate automatic verification automatically. Schedules created by an older holo (invoking plain `holo backup create`) continue running without automatic verification until the user re-runs `holo backup schedule ...`; `holo backup schedule show` warns on stderr with the exact reinstall command when `backup_verify_days >= 1`.
- Document older-schedule reinstallation, first-run verification, and `backup_verify_days` / `backup_verify_data` tuning (including rollback via `holo config set backup_verify_days 0`) in `docs/upgrade-notes.md`.
