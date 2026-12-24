## MODIFIED Requirements

### Requirement: Notification messages

The end message SHALL be titled `Backup finished`, `failed`, `skipped`, or `interrupted on <host>` using Pushover HTML with bold labels for run time/duration, apps largest first (packed added and total bytes), failures, remote status (`direct`, `uploaded`, `upload failed`, `not uploaded`, `not set`), nonzero removals, and `Free in backup_dir` (`backup_keep_local >= 1`). Cut titles at 250 and bodies at 1,024 chars without splitting tags; failed/skipped/interrupted use priority 1, others 0.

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

#### Scenario: Restart failure

- **GIVEN** a scheduled stop-mode run in which Docker cannot start a container of `plex` again after its backup
- **WHEN** the run ends with exit 1
- **THEN** Pushover receives `Backup failed on <host>`, and the body has `<b>Failed</b> plex (restart)` and no `plex` app row
- **AND** `backup-stopped` keeps the container for the next backup or restore

#### Scenario: Direct-to-remote summary reports direct and omits local free space

- **GIVEN** `backup_keep_local` is `0` and a scheduled run streams directly to `backup_remote`, pruning 1 expired remote run
- **WHEN** the run ends
- **THEN** Pushover receives `Backup finished on <host>` with `<b>Remote</b> direct`, `<b>Cleanup</b> removed 1 remote run`, and no `Free in backup_dir` line

## REMOVED Requirements

### Requirement: Zero local retention cleanup line

**Reason**: With Restic, `backup_keep_local = 0` streams directly to the remote repository without staging or deleting a local copy.
**Migration**: None required.
