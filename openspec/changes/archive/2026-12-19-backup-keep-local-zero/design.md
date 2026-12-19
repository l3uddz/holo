# Design

## Context

`holo-backup` currently requires `backup_keep_local >= 1` (`crates/holo-config/src/key.rs`), computes local retention cutoffs using `oldest_healthy(names, keep)` (`crates/holo-backup/src/retention.rs`), and reads size estimates solely from finished healthy runs inside `backup_dir` (`Estimate::read` in `crates/holo-backup/src/run/mod.rs`). When `backup_keep_local = 1`, `backup_dir` must fit two full backup runs simultaneously during every backup. See `proposal.md` for motivation and scope.

## Goals / Non-Goals

**Goals:**
- Support `backup_keep_local = 0` safely when `backup_remote` is configured, never removing a local run until upload and post-upload verification (`rclone check` / `rclone cryptcheck` and `manifest.toml` check) succeed.
- Preserve accurate run-size estimation (`check_free_space`, `backup_min_free`, `--dry-run`, progress `~<total>`, and `check_app_data` mount-down safety) even when `backup_dir` is empty between runs, without invoking `rclone` during `--dry-run` or pre-backup checks.
- Keep `backup_dir` strictly free of extra hidden files (containing only run folders, matching existing backup directory contracts).

**Non-Goals:**
- Streaming archives directly to `rclone` without local staging.
- Allowing `backup_keep_remote = 0`.
- Querying `backup_remote` over the network during `--dry-run`.

## Decisions

### 1. Preference validation and config warnings (`crates/holo-config`)
- **`key.rs`**: Split `check_backup_keep` into range-checked validation: `BackupKeepLocal` accepts `0..=1000` (error: `"backup_keep_local must be a number from 0 to 1000"`), while `BackupKeepRemote` keeps `1..=1000` (error: `"backup_keep_remote must be a number from 1 to 1000"`). Keep `BackupKeepLocal` default at `"1"`.
- **`cli.rs`**: Keep `Key::validate` independent per key so users can configure `backup_keep_local` and `backup_remote` in either order (and so `HOLO_BACKUP_KEEP_LOCAL=0` env overrides work naturally). After saving `holo config set backup_keep_local 0` when `backup_remote` is unset — or `holo config unset backup_remote` when effective `backup_keep_local` is `0` — log a `warn!` stating that `holo backup create` requires `backup_remote` while `backup_keep_local` is `0`.
- **Runtime guard (`crates/holo-backup/src/run/mod.rs`)**: In `Create::prepare_with_lock` (which both real `holo backup create` and `--dry-run` call before stopping containers or writing files), check `keep_count(config, Key::BackupKeepLocal)? == 0 && config.get(Key::BackupRemote).is_none()` and bail with an error naming both `backup_remote` and `backup_keep_local`.

### 2. Zero-local retention algorithm (`crates/holo-backup/src/retention.rs`)
- In `oldest_healthy(names, keep)`, note that `keep == 0` previously computed `healthy.len().checked_sub(0)` -> `healthy.get(healthy.len())` -> `None`, which silently deleted nothing.
- Store `keep: usize` on `RemotePlan` (from `RemotePlan::new`) and add pure helpers `confirmed_oldest(&self) -> Option<&str>` (computing `oldest_healthy` over confirmed healthy uploads in `self.uploaded` using `self.keep`, also reused by `expiries`) and `newest_healthy_uploaded(&self) -> Option<&str>` (max healthy key in `self.uploaded`).
- Handle `keep == 0` explicitly in `local_plan` via `local_plan_zero`:
  - **Fail-closed safety invariant**: if `remote` is `None`, never delete anything (return empty `plan.delete`, still collecting `other_hosts`).
  - **When `remote` is `Some(remote)`**:
    - Let `confirmed_cutoff = remote.confirmed_oldest()` and `newest_healthy_remote = remote.newest_healthy_uploaded()`.
    - For each local run with a valid timestamp:
      - If `run.host` is `Some(other)` where `other != host`: add to `plan.other_hosts` (keep).
      - Else if `run.finished() && run.host.as_deref() == Some(host)`:
        - If `remote.uploaded.contains_key(&run.name)` -> add to `plan.delete` (this exact run is confirmed on the remote: upload, `rclone check`/`cryptcheck`, `manifest.toml` upload, and post-copy manifest size check all succeeded).
        - Else if `remote.failed_checks.is_empty() && confirmed_cutoff.is_some_and(|cutoff| time < cutoff)` -> add to `plan.delete` (no pre-upload archive check failed in this pass, and at least `backup_keep_remote` strictly newer healthy runs are already confirmed on the remote).
        - Else if `remote.protects(time)` -> increment `plan.kept_not_uploaded` (keep locally for retry with `holo backup upload`; covers failed uploads, Google Drive daily limits, failed post-upload checks, and failed pre-upload SHA-256 checks).
        - Else -> keep locally without incrementing `kept_not_uploaded` (protects older un-uploaded runs when a newer run failed its pre-upload check or failed to upload so `confirmed_cutoff` is not yet satisfied, without inflating `kept_not_uploaded` above `pending_count`).
      - Else (`.partial` or manifestless folder):
        - If `remote.failed_checks.is_empty() && newest_healthy_remote.is_some_and(|newest| time < newest)` -> add to `plan.delete`.
- **Safety guarantee**: a finished local run is deleted only if either it itself is confirmed on the remote, or `failed_checks` is empty and at least `backup_keep_remote` (`>= 1`) strictly newer healthy runs are already confirmed on the remote. When `failed_checks` is non-empty, only confirmed uploads can be deleted.
- **Same path for both `holo backup create` and `holo backup upload`**: Both already go through `remote::maintain`, which runs `list -> finish_expiries -> upload_missing -> expire -> local_plan -> warn_pending -> delete_local_runs`. If the remote listing fails, `remote::maintain` returns early before `local_plan`, so nothing local is deleted.

### 3. Dry-run preview (`crates/holo-backup/src/run/retention_run.rs`)
- In `preview_retention`:
  - When `keep == 0` and `backup_remote` is set:
    - Do not invoke `rclone`.
    - Report `would upload the run to <remote>/<host>`.
    - If `manifest.healthy()`, build a preview deletion list containing the planned run `manifest.time` plus existing finished runs of this host and `.partial`/manifestless folders older than `manifest.time` (preserving `other_hosts` notes), and log `would remove run <name> locally after the remote listing and verified upload succeed` for each.
    - If `!manifest.healthy()` (a planning failure occurred), keep existing healthy local runs and do not claim the failed plan removes them (matching existing planning-failure semantics).

### 4. Persistent last-known run estimate cache (`crates/holo-backup/src/run/estimate.rs`, `run/mod.rs`, and `restore.rs`)
- **Location**: `config.path().with_file_name("backup-last-run.toml")`, mode `0600`, written atomically via `holo_sys::fs::replace(..., AtomicWrite::private())`.
  - **Why next to `config.toml` (not `backup_dir` or `$XDG_STATE_HOME`)**:
    - Keeps `backup_dir` strictly containing only run folders (so `backup_dir` is genuinely empty after `backup_keep_local = 0` prunes a run, and no test or user script sees stray files in `backup_dir`).
    - Matches `backup.lock` and `backup-stopped`, scoping automatically to `HOLO_CONFIG` (avoiding collisions across multi-config hosts and parallel tests).
    - Never archived into `holo.tar.zst` (because `config_archive/backup.rs` only archives `config.toml`, `env.toml`, and stacks).
- **Schema** (TOML, keyed by host name):
  ```toml
  [hosts.<host>]
  run = "20261201T030000Z"
  stacks = true
  config = 4096

  [hosts.<host>.apps]
  plex = 273804165120
  ```
  Contains zero secrets, zero file paths, and zero exclusion patterns.
- **Read rule (`Estimate::read`)**:
  - Scan `backup_dir` for the newest healthy local run for `host` (identical to today).
  - If a healthy local run exists in `backup_dir`, return it immediately without consulting `backup-last-run.toml`. This guarantees local runs always take precedence (keeping default hosts and local-run tests unchanged).
  - Only when `backup_dir` holds no healthy local run for `host`, read the cached entry for `host` from `backup-last-run.toml` (ignoring `NotFound`; logging a warning and ignoring if corrupt or symlinked so a damaged cache never bricks backups).
  - Keep `missing_config_message()` reading `backup_dir` directly without the cache (since local `holo restore <time> --config` requires a local run folder in `backup_dir`).
- **Write sites (written only when `backup_keep_local == 0`)**:
  - Only write `backup-last-run.toml` when effective `backup_keep_local == 0`, so default (`backup_keep_local >= 1`) hosts never create the file and keep 100% identical behavior even after `holo backup rm`.
  - After `ArchiveRun::archive` finishes a healthy run (`!failed && manifest.healthy()`) while `backup_keep_local == 0`, save the run's estimate to `backup-last-run.toml` for `manifest.host` before `maintain()` can delete the local run.
  - In `remote::maintain` (covering `holo backup upload` after switching `backup_keep_local` to `0` or retrying a previously failed upload), when `keep_local == 0`, before `delete_local_runs`, read the newest healthy local run in `backup_dir` for `host` and save it to `backup-last-run.toml` if one exists.
  - Writing errors log a `warn!` and do not fail the backup/upload (cache is advisory, never allowed to fail an otherwise complete backup).
- **Restore protection (`crates/holo-backup/src/restore.rs`)**:
  - Add `backup-last-run.toml` to the active config-directory paths protected during app restore alongside `locks` and `backup-stopped`.

### 5. Pushover summary wording (`crates/holo-backup/src/notify.rs`, `run/retention_run.rs`)
- Track `pub removed_current_local: bool` on `Summary`.
- In `delete_local_runs`, when a removed run name equals `summary.name`, set `summary.removed_current_local = true` alongside incrementing `summary.removed_local`.
- In `Summary::cleanup()`:
  - When `removed_current_local` is `false` (`backup_keep_local >= 1` or upload failed): output is byte-identical to today (`removed <N> local run(s)` / `removed <M> remote run(s)`).
  - When `removed_current_local` is `true`:
    - `removed_local == 1`: local part is `"local copy after upload"` (yielding `"removed local copy after upload"` or `"removed local copy after upload and <M> remote run(s)"`).
    - `removed_local > 1`: local part is `"local copy and <N-1> older local run(s)"` (plus `" and <M> remote run(s)"` if `removed_remote > 0`).

### 6. Secrets, error handling, and complexity
- `backup-last-run.toml` holds only run timestamps, boolean stack presence, app names, and byte counts (mode `0600`, no secrets, no paths, no exclusion rules).
- Extract estimate-cache serialization/read/write into a small helper module (`crates/holo-backup/src/run/estimate.rs` or helpers inside `run/mod.rs`) and keep `local_plan` split cleanly (`local_plan_zero` helper) so every production function stays under cognitive complexity 10 with no panics outside tests.

## Risks / Trade-offs

- [Corrupt or unwritable `backup-last-run.toml`] → Warn and fall back to scanning `backup_dir` without aborting the backup; write through symlink-safe atomic `holo_sys::fs::replace(..., AtomicWrite::private())`.
- [Stale `backup-last-run.toml` if the user intentionally wipes all app folders] → Documented in `docs/backup.md`: recreate empty app folders or remove `<config_dir>/backup-last-run.toml` to clear the cached estimate.
- [Empty `backup_dir` under `backup_keep_local = 0` means no local copy for `holo restore latest` or missing-config safeguard] → Documented in `docs/backup.md`: run `holo backup download latest` before `holo restore latest`, and note that the missing-config-file safeguard only inspects local runs in `backup_dir`.
- [Host clock set backward while newer healthy runs are already confirmed on the remote] → Matches existing remote-window behavior: an older-timestamped new run falls outside the confirmed remote window (`confirmed_oldest`), so zero local retention removes it locally rather than keeping it ahead of newer confirmed remote runs.
- [Single-app backup overwriting the cached full-run estimate] → Matches existing `backup_dir` behavior (`Estimate::read` already uses the newest healthy run for this host, per `openspec/specs/backup/spec.md`). Scheduled backups always cover all apps, keeping the cache accurate for scheduled runs.
- [Switching a host from `backup_keep_local = 1` to `0` and immediately running `holo backup upload`] → `remote::maintain` refreshes `backup-last-run.toml` from the newest healthy local run before pruning it, so the estimate is never lost on transition.
