## MODIFIED Requirements

### Requirement: Notification messages

The end message SHALL be titled `Backup finished`, `failed`, `skipped` or `interrupted on <host>`. It SHALL use Pushover HTML with a bold label per line for the run time and duration, the apps largest first, failed apps by category, the upload, nonzero runs deleted, and the free space. holo SHALL cut a title to 250 and a body to 1,024 characters, counting the closing `…`, and never split a tag. Failed, skipped and interrupted messages SHALL use priority 1, others 0.

#### Scenario: Failed app

- **GIVEN** a scheduled run in which `plex` fails
- **WHEN** the run ends
- **THEN** Pushover receives `Backup failed on <host>` at priority 1, and its body names `plex`

#### Scenario: Skipped run

- **GIVEN** a scheduled run that `backup_min_free` skips
- **WHEN** holo skips it
- **THEN** Pushover receives `Backup skipped on <host>` at priority 1, with the free space and minimum, plus the estimate and space left when holo has an estimate
- **AND** `holo backup schedule show` shows the last run as `failed`

#### Scenario: Older upload failed

- **GIVEN** a scheduled run uploads its own run, and an older run still fails to upload
- **WHEN** the run ends
- **THEN** the end message says this run was uploaded and that 1 older run is not on the remote yet

#### Scenario: Readable summary

- **GIVEN** a scheduled run `20261203T060045Z` that saves `ss` (77.0 MiB) and `dockflare` (3.0 KiB) in 21 seconds, uploads the run, and removes 1 local run and no remote run
- **WHEN** the run ends
- **THEN** Pushover receives the request with `html=1`, and the body has the lines `<b>Run</b> 2026-12-03 06:00 UTC, took 21s`, `<b>Apps</b> 2, 77.0 MiB`, `• ss 77.0 MiB`, `• dockflare 3.0 KiB`, `<b>Remote</b> uploaded`, `<b>Cleanup</b> removed 1 local run` and `<b>Free in backup_dir</b>` with the free space

#### Scenario: More apps than fit

- **GIVEN** a scheduled run that saves 60 apps, in which `plex` fails
- **WHEN** the run ends
- **THEN** the body is at most 1,024 characters, keeps the `Failed` line with `plex` and the `Remote`, `Cleanup` and `Free in backup_dir` lines, and shows the largest apps that fit as whole lines, followed by `• … <N> more apps`
- **AND** a failure list that does not fit ends with `… <N> more`

#### Scenario: Restart failure

- **GIVEN** a scheduled stop-mode run in which Docker cannot start a container of `plex` again after its archive
- **WHEN** the run ends with exit 1
- **THEN** Pushover receives `Backup failed on <host>`, and the body has `<b>Failed</b> plex (restart)` and no `plex` app row
- **AND** `backup-stopped` keeps the container for the next backup or restore
