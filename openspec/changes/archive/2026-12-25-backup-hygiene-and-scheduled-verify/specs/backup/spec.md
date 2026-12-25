# Spec Delta

## MODIFIED Requirements

### Requirement: Verify repository

`holo backup verify [--remote] [--host <host>] [--read-data | --read-data-subset <spec>]` SHALL take the backup lock and run `restic check --retry-lock 30s` against the active repository (remote when `--remote` or `--host` is given, or when `backup_keep_local` is `0`; local `<backup_dir>/repo` when `backup_keep_local >= 1`). It SHALL forward `--read-data` or `--read-data-subset`, not update scheduled verify state, exit 0 on pass, and fail otherwise.

#### Scenario: Verify local repository structure

- **WHEN** `backup_keep_local` is `1` and the user runs `holo backup verify`
- **THEN** holo takes the backup lock, runs `restic check --retry-lock 30s` against `<backup_dir>/repo`, leaves scheduled verification state unchanged, and exits with 0 when it passes

#### Scenario: Sampled data verification on remote

- **GIVEN** `backup_remote` is set
- **WHEN** the user runs `holo backup verify --remote --read-data-subset 5%`
- **THEN** holo takes the backup lock and runs `restic check --retry-lock 30s --read-data-subset 5%` against `rclone:<backup_remote>/<host>/repo`

#### Scenario: Verify another host implies remote

- **GIVEN** `backup_keep_local` is `1` and `backup_remote` is `r2:holo-backups`
- **WHEN** the user runs `holo backup verify --host old-host`
- **THEN** holo checks `rclone:r2:holo-backups/old-host/repo`, not the local repository

#### Scenario: Damaged repository fails verification

- **GIVEN** a packfile in the repository is corrupted
- **WHEN** the user runs `holo backup verify --read-data`
- **THEN** `restic check` fails and holo exits with 1 reporting the verification error

## ADDED Requirements

### Requirement: Host-side Restic temporary directory

Real locked host-side `restic` commands (`backup create`, `upload`, `prune`, `verify`, `rm`, `restore`) SHALL set child `TMPDIR` to a per-invocation mode-`0700` subdirectory of `$XDG_CACHE_HOME/holo/restic-tmp` (or `$HOME/.cache/holo/restic-tmp`, else system temp) and remove it on exit. Password files SHALL stay outside that `TMPDIR` (`$XDG_RUNTIME_DIR`, else system temp). Dry runs and unlocked readers (`ls`, `show`) SHALL not create `restic-tmp`.

#### Scenario: Host-side prune writes temporary packs outside /tmp

- **GIVEN** `XDG_CACHE_HOME` points to a disk-backed folder and a host-side `holo backup prune` runs
- **WHEN** holo invokes `restic prune`
- **THEN** the child `restic` process receives `TMPDIR` pointing to a mode-`0700` subdirectory inside `$XDG_CACHE_HOME/holo/restic-tmp`, its `--password-file` lives outside that subdirectory, and holo removes that subdirectory when `restic` exits

#### Scenario: Read-only commands and dry runs do not create restic-tmp

- **GIVEN** `$XDG_CACHE_HOME/holo/restic-tmp` does not exist
- **WHEN** the user runs `holo backup ls`, `holo backup show`, `holo backup create --dry-run`, `holo backup prune --dry-run`, or `holo restore --dry-run`
- **THEN** holo completes without creating `$XDG_CACHE_HOME/holo/restic-tmp`

### Requirement: Automatic stale Restic cache cleanup

After a real locked backup command (`backup create`, `upload`, `prune`, `verify`, `rm`) succeeds without interruption and `RESTIC_CACHE_DIR` is a user-owned dir, holo SHALL run `restic cache --cleanup --no-size` under a non-blocking exclusive `.holo-cache.lock`, warning on failure or stderr without failing. Cache-using calls SHALL take a non-blocking shared lock, falling back to `--no-cache` if busy or unsafe. Dry runs SHALL use `--no-cache` without touching the cache or lock.

#### Scenario: Stale cache directory removed during backup create or prune

- **GIVEN** `RESTIC_CACHE_DIR` holds an unused repository cache directory or `restic-check-cache-*` directory older than 30 days and no reader holds the cache lock
- **WHEN** `holo backup create` or `holo backup prune` succeeds cleanly
- **THEN** holo runs `restic cache --cleanup --no-size` under the exclusive cache lock and removes the stale directory

#### Scenario: Partial cache cleanup failure warns even when Restic exits 0

- **GIVEN** `RESTIC_CACHE_DIR` holds a stale directory containing an unremovable file so `restic cache --cleanup --no-size` writes a warning to stderr and exits 0
- **WHEN** `holo backup prune` finishes cleanly
- **THEN** holo logs a sanitized warning naming the cleanup diagnostic and still exits with 0

#### Scenario: Concurrent cache cleanup falls back to --no-cache without blocking

- **GIVEN** another process holds the exclusive `.holo-cache.lock` inside `RESTIC_CACHE_DIR`, or `.holo-cache.lock` is an unsafe symlink
- **WHEN** the user runs `holo backup ls`, `holo backup show`, or a containerized `holo backup create`
- **THEN** holo falls back to `--no-cache` for that invocation without blocking or failing the command

#### Scenario: Cleanup skips when an active call holds the shared cache lock

- **GIVEN** another process holds a shared `.holo-cache.lock` inside `RESTIC_CACHE_DIR`
- **WHEN** `holo backup prune` succeeds
- **THEN** holo skips `restic cache --cleanup --no-size` without blocking and leaves the stale directory untouched

#### Scenario: Dry runs leave persistent cache and cache lock untouched

- **GIVEN** `RESTIC_CACHE_DIR` is either absent or holds a stale cache directory older than 30 days with no `.holo-cache.lock`
- **WHEN** the user runs `holo backup create --dry-run`, `holo backup prune --dry-run`, or `holo restore --dry-run`
- **THEN** holo passes `--no-cache` on every Restic call, creates neither `RESTIC_CACHE_DIR` nor `.holo-cache.lock`, leaves existing stale cache directories and their timestamps unchanged, and runs no `restic cache --cleanup`

#### Scenario: Unlocked readers never delete stale caches

- **GIVEN** `RESTIC_CACHE_DIR` holds a cache directory older than 30 days
- **WHEN** the user runs `holo backup ls` or `holo backup show`
- **THEN** holo does not run `restic cache --cleanup` and leaves unrelated stale directories intact

### Requirement: Scheduled verification state persistence

holo SHALL store per-host, per-repo (`local`, `remote`) verify state (`repo_id`, `last_date`, `next_slice`, `slice_total`) in `<config_dir>/backup-state.toml` (mode `0600`, atomic symlink-safe, backward-compatible). Healthy-run and verify writes SHALL update in place without erasing each other, other hosts, or prune flags. Verify state SHALL update only on pass (warning on write error without failing), resetting invalid `next_slice` to `1`.

#### Scenario: Passing rotating check advances slice state

- **GIVEN** `backup_verify_data` is `rotate/20` and `backup-state.toml` has no prior verification record for this host
- **WHEN** a scheduled backup passes remote verification on slice `1/20`
- **THEN** `backup-state.toml` records the repository ID, the run's calendar date in `timezone` (or UTC), `next_slice = 2`, and `slice_total = 20` with mode `0600`

#### Scenario: Direct-to-remote healthy run preserves verification state

- **GIVEN** `backup_keep_local` is `0` and `backup-state.toml` already records a passing `remote_verify` entry for this host
- **WHEN** a subsequent healthy manual or scheduled direct-to-remote backup updates the host's last-healthy-run metadata
- **THEN** `backup-state.toml` keeps `remote_verify` (`repo_id`, `last_date`, `next_slice`, and `slice_total`) intact alongside the updated run metadata

#### Scenario: Failed check leaves slice state unchanged

- **GIVEN** `backup_verify_data` is `rotate/20` and `backup-state.toml` records `next_slice = 3`
- **WHEN** a scheduled verification of slice `3/20` fails
- **THEN** `backup-state.toml` keeps `next_slice = 3` and the previous `last_date` so the next scheduled run retries slice `3/20`

#### Scenario: Changing slice total or repository ID resets rotation to slice 1

- **GIVEN** `backup-state.toml` records `next_slice = 7` and `slice_total = 20` for an earlier repository or denominator
- **WHEN** the user changes `backup_verify_data` to `rotate/12`, or points `backup_remote`/`backup_dir` at a different Restic repository ID
- **THEN** holo verifies slice `1` immediately on the next due scheduled run and records the new `repo_id`, `next_slice = 2`, and `slice_total` on success

#### Scenario: Non-rotating pass preserves slice fields and state write failures warn

- **GIVEN** `backup_verify_data` is `5%` and `backup-state.toml` holds prior `next_slice = 4` and `slice_total = 20` for the same `repo_id`
- **WHEN** a scheduled check passes
- **THEN** holo updates `last_date` while keeping `next_slice = 4` and `slice_total = 20` (clearing them only if `repo_id` changed), and if writing `backup-state.toml` fails after a passing check, holo logs a sanitized warning without failing the backup
