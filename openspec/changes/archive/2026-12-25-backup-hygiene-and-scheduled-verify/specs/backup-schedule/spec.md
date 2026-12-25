# Spec Delta

## MODIFIED Requirements

### Requirement: Scheduled runs

A run that the timer starts SHALL be an ordinary `holo backup create` with every app, upload, retention, and periodic verification when due. Its log SHALL go to the user's journal without colour. When another backup command holds the lock, the scheduled run SHALL fail and the timer SHALL try again at the next scheduled time.

#### Scenario: Busy at the scheduled time

- **GIVEN** the user runs `holo restore` at the scheduled time
- **WHEN** the timer starts `holo backup create`
- **THEN** the scheduled run fails because the backup lock is held, and `holo backup schedule show` shows the last run as `failed`

### Requirement: Schedule from an older holo

When the service file's command lacks `--scheduled` and either `backup_notify` is set or `backup_verify_days` is at least `1`, `holo backup schedule show` SHALL note on stderr that the schedule was set by an older holo and skips the active scheduled features (notifications, automatic verification, or both). It SHALL give the command that sets it again, with the installed time as `--at` and, for a weekly schedule, the installed day as `--day`.

#### Scenario: Old service file

- **GIVEN** `backup_notify` is `pushover`, the schedule is `weekly sat 02:30`, and the service runs `holo backup create`
- **WHEN** the user runs `holo backup schedule show`
- **THEN** stderr says to run `holo backup schedule weekly --day sat --at 02:30` again

#### Scenario: Old service file without Pushover when verification is enabled

- **GIVEN** `backup_notify` is unset, `backup_verify_days` is `7`, the schedule is `daily 03:00`, and the service runs `holo backup create`
- **WHEN** the user runs `holo backup schedule show`
- **THEN** stderr notes that the schedule was set by an older holo and skips automatic verification, and tells the user to run `holo backup schedule daily --at 03:00` again

#### Scenario: Old service file with both notifications and verification off

- **GIVEN** `backup_notify` is unset, `backup_verify_days` is `0`, and the service runs `holo backup create`
- **WHEN** the user runs `holo backup schedule show`
- **THEN** stderr prints no reinstall note

### Requirement: Notification messages

The end message SHALL be titled `Backup finished`, `failed`, `skipped`, or `interrupted on <host>` in Pushover HTML with bold labels for run time/duration, apps largest first (packed added and total bytes), failures, remote (`direct`, `uploaded`, `upload failed`, `not uploaded`, `not set`), nonzero removals, `Verify` when run, and `Free in backup_dir` (`backup_keep_local >= 1`). Cut titles at 250 and bodies at 1,024 chars without splitting tags; only `finished` uses priority 0 (others 1).

#### Scenario: Failed app

- **GIVEN** a scheduled run in which `plex` fails
- **WHEN** the run ends
- **THEN** Pushover receives `Backup failed on <host>` at priority 1, and its body names `plex`

#### Scenario: Skipped run

- **GIVEN** a scheduled local run that `backup_min_free` skips
- **WHEN** holo skips it
- **THEN** Pushover receives `Backup skipped on <host>` at priority 1, with the free space and minimum
- **AND** `holo backup schedule show` shows the last run as `failed`

#### Scenario: Older upload failed

- **GIVEN** a scheduled run copies its own run to remote, and an older local run still fails to copy
- **WHEN** the run ends
- **THEN** the end message says this run was uploaded and that 1 older run is not on the remote yet

#### Scenario: Readable summary

- **GIVEN** a scheduled run `20261223T060045Z` with `backup_keep_local` `1` that saves `ss` (added 12.0 MiB, 77.0 MiB total) and `dockflare` (added 0 B, 3.0 KiB total) in 21 seconds, copies the run to remote, and removes 1 local run
- **WHEN** the run ends
- **THEN** Pushover receives the request with `html=1`, and the body has bold labelled lines for `Run`, `Apps`, `Remote` (`uploaded`), `Cleanup`, and `Free in backup_dir`

#### Scenario: More apps than fit

- **GIVEN** a scheduled run that saves 60 apps, in which `plex` fails
- **WHEN** the run ends
- **THEN** the body is at most 1,024 characters, keeps the `Failed` line with `plex` and the `Remote`, `Cleanup`, and `Free in backup_dir` lines, and shows the largest apps that fit followed by `• … <N> more apps`
- **AND** a failure list that does not fit ends with `… <N> more`

#### Scenario: More apps than fit with verification

- **GIVEN** a scheduled run that saves 60 apps cleanly, removes 1 expired run, and passes verification on slice `1/20`
- **WHEN** the run ends
- **THEN** the body is at most 1,024 characters, keeps the `Remote`, `Cleanup`, `Verify` (`passed (slice 1/20)`), and `Free in backup_dir` (when local is enabled) lines, and shows the largest apps that fit followed by `• … <N> more apps`

#### Scenario: Restart failure

- **GIVEN** a scheduled stop-mode run in which Docker cannot start a container of `plex` again after its backup
- **WHEN** the run ends with exit 1
- **THEN** Pushover receives `Backup failed on <host>`, and the body has `<b>Failed</b> plex (restart)` and no `plex` app row
- **AND** `backup-stopped` keeps the container for the next backup or restore

#### Scenario: Direct-to-remote summary reports direct and omits local free space

- **GIVEN** `backup_keep_local` is `0` and a scheduled run streams directly to `backup_remote`, pruning 1 expired remote run
- **WHEN** the run ends
- **THEN** Pushover receives `Backup finished on <host>` with `<b>Remote</b> direct`, `<b>Cleanup</b> removed 1 remote run`, and no `Free in backup_dir` line

#### Scenario: Scheduled verification passes in Pushover summary across modes

- **GIVEN** a scheduled direct-to-remote backup where periodic verification passes with `backup_verify_data` set to `rotate/20` (slice `1/20`), `off`, `all`, `5%`, or `500M`
- **WHEN** the run ends
- **THEN** Pushover receives `Backup finished on <host>` at priority 0 with `<b>Verify</b> passed (slice 1/20)`, `passed (structure only)`, `passed (all data)`, `passed (5% data)`, or `passed (500M data)` respectively

#### Scenario: Scheduled verification fails in Pushover summary

- **GIVEN** a scheduled direct-to-remote backup where periodic verification fails on slice `3/20`
- **WHEN** the run ends
- **THEN** Pushover receives `Backup failed on <host>` at priority 1 with `<b>Verify</b> failed (slice 3/20)`

#### Scenario: Local and remote verification results in Pushover summary

- **GIVEN** `backup_keep_local` is `1` and `backup_remote` is set, and a scheduled run verifies both repositories with `local` passing slice `2/20` and `remote` failing slice `2/20`
- **WHEN** the run ends
- **THEN** Pushover receives `Backup failed on <host>` at priority 1 with `<b>Verify</b> local passed (slice 2/20); remote failed (slice 2/20)`

#### Scenario: Verification omitted when not due

- **GIVEN** a scheduled run where no repository is due for verification (or `backup_verify_days` is `0`)
- **WHEN** the run ends
- **THEN** the Pushover body contains no `Verify` line

## ADDED Requirements

### Requirement: Periodic scheduled integrity verification

After a clean `holo backup create --scheduled` with `backup_verify_days >= 1`, holo SHALL run `restic check --retry-lock 30s` under the backup lock on each due active repo (`local` if `backup_keep_local >= 1`, `remote` if `backup_remote` is set) using `backup_verify_data`. A repo is due if `repo_id` or `last_date` is missing/changed, `elapsed >= backup_verify_days`, or `elapsed < -1` calendar days in `timezone` (or UTC). Failure warns and exits 1; signal exits 130.

#### Scenario: First scheduled run verifies immediately

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, `backup_verify_days` is `7`, `backup_verify_data` is `rotate/20`, and no prior verification is recorded
- **WHEN** `holo backup create --scheduled` finishes backup and maintenance cleanly
- **THEN** holo runs `restic check --retry-lock 30s --read-data-subset 1/20` on the remote repository, logs completion, records the repository ID, check date, and `next_slice = 2`, and exits with 0

#### Scenario: Scheduled run within interval skips verification

- **GIVEN** the remote repository (matching the stored `repo_id`) was verified 3 calendar days ago and `backup_verify_days` is `7`
- **WHEN** `holo backup create --scheduled` runs
- **THEN** holo does not run `restic check` and leaves the recorded verification state unchanged

#### Scenario: Weekly run uses calendar days across timer jitter

- **GIVEN** the previous check ran on `2026-12-19` at `06:04 UTC` with `backup_verify_days` `7` and `timezone` `UTC`
- **WHEN** the next scheduled backup runs on `2026-12-26` at `06:00 UTC` (6 days 23 hours 56 minutes later)
- **THEN** holo counts 7 calendar days, treats the repository as due, and runs `restic check` on the next slice

#### Scenario: Future recorded date self-heals while tolerating a one-day timezone shift

- **GIVEN** `backup_verify_days` is `7` and `backup-state.toml` records `last_date` 10 calendar days in the future for the current `repo_id`
- **WHEN** `holo backup create --scheduled` runs
- **THEN** holo treats the repository as due, runs `restic check`, and overwrites `last_date` with the current calendar date on success
- **AND** when `last_date` is only 1 calendar day in the future (e.g. after a `timezone` change), holo does not treat it as due yet

#### Scenario: Local and remote repositories are both verified when active

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` is set, and both repositories are due
- **WHEN** `holo backup create --scheduled` finishes backup, upload, and retention cleanly
- **THEN** holo verifies the local repository and the remote repository, continuing to verify the remote repository even if the local check fails

#### Scenario: Manual create or failed scheduled run skips verification

- **GIVEN** a manual `holo backup create` (without `--scheduled`), or a scheduled run where an app backup, upload, or prune failed, or `backup_verify_days` is `0`
- **WHEN** the command finishes
- **THEN** holo runs no `restic check` and leaves recorded verification state unchanged

#### Scenario: Verification data modes map to Restic flags

- **GIVEN** `backup_verify_days` is `1` and `backup_verify_data` is set to `off`, `all`, `5%`, `500M`, or `rotate/12`
- **WHEN** scheduled verification runs
- **THEN** holo runs `restic check --retry-lock 30s` with no data flag for `off`, `--read-data` for `all`, `--read-data-subset 5%` for `5%`, `--read-data-subset 500M` for `500M`, and `--read-data-subset <n>/12` for `rotate/12`

#### Scenario: Verification failure exits non-zero without advancing state

- **GIVEN** `restic check` reports repository corruption during `holo backup create --scheduled`
- **WHEN** verification fails
- **THEN** holo warns with the sanitized error, leaves `last_date` and `next_slice` unchanged, and exits with 1

#### Scenario: Signal during scheduled verification exits 130 and preserves state

- **GIVEN** `backup_keep_local` is `1` and `backup_remote` is set, `local` verification already passed, and `restic check` is running on `remote`
- **WHEN** SIGTERM or SIGINT arrives during the remote verification check
- **THEN** holo cancels `restic check`, runs no further checks, leaves `remote_verify` unchanged while keeping the completed `local_verify` pass, warns that verification was interrupted and the backup run was saved, sends Pushover `Backup interrupted on <host>` at priority 1 (`the run was saved; verification was interrupted`, retaining the local pass and omitting any failed entry for `remote`), and exits with 130

#### Scenario: Unreadable timezone fails scheduled backup before writing when verification is enabled

- **GIVEN** `backup_verify_days` is `7` and `timezone` is set to a zone whose tzdata cannot be loaded
- **WHEN** `holo backup create --scheduled` starts
- **THEN** holo fails before taking a snapshot, stopping containers, or writing snapshots

#### Scenario: Disabled verification skips timezone loading on a local-only host

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` is unset, `backup_verify_days` is `0`, and `timezone` points to an unloadable zone
- **WHEN** `holo backup create --scheduled` runs
- **THEN** holo does not fail on timezone loading and completes the local backup without verification
