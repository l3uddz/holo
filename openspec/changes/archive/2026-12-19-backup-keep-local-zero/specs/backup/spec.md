## ADDED Requirements

### Requirement: Zero local retention requires a backup remote

When `backup_keep_local` is `0` and `backup_remote` is unset, `holo backup create` (with or without `--dry-run`) SHALL fail before stopping containers, writing any run, or deleting any local run, naming `backup_remote` and `backup_keep_local`.

#### Scenario: Zero local retention without backup_remote is refused

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is unset
- **WHEN** the user runs `holo backup create` or `holo backup create --dry-run`
- **THEN** holo fails before stopping any container, writing any run, or deleting any local run, and the error names `backup_remote` and `backup_keep_local`

### Requirement: Zero local retention

When `backup_keep_local` is `0` and `backup_remote` is set, local retention SHALL delete a finished run of this host only if it is confirmed uploaded or, with no failed pre-upload check in this pass, strictly older than the newest `backup_keep_remote` confirmed healthy remote runs. `.partial` and manifestless folders SHALL be deleted only with no failed check and a strictly newer healthy remote run. Without a remote listing, it SHALL delete nothing.

#### Scenario: Zero local retention removes local copy after verified upload

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is set
- **WHEN** `holo backup create` writes a run, uploads it to `backup_remote`, and passes post-upload verification (`rclone check` or `rclone cryptcheck` and remote `manifest.toml` verification)
- **THEN** holo removes the local run folder (and any older uploaded local runs of this host), leaving `backup_dir` free of those runs, and logs `· removed run <name>` for each

#### Scenario: Zero local retention removes older partial run once a newer healthy run is on the remote

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, and `backup_dir` holds `20261201T030000Z.partial`
- **WHEN** `holo backup create` writes and uploads the healthy run `20261202T030000Z`
- **THEN** holo removes both `20261201T030000Z.partial` and `20261202T030000Z` locally

#### Scenario: Upload or verification fails with zero local retention

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is set
- **WHEN** `holo backup create` writes a run, and its upload (such as a Google Drive daily upload limit) or post-upload check fails
- **THEN** holo keeps the run in `backup_dir`, warns that 1 local run is not on the remote yet and that local retention kept 1 of them, tells the user to run `holo backup upload` when the remote works, and exits with 1

#### Scenario: Pre-upload check failure keeps older un-uploaded local run under zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_keep_remote` is `1`, the remote has no confirmed healthy run, `backup_dir` holds an older healthy local run A and a newer local run B whose archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that B failed its pre-upload check, deletes neither A nor B, and exits with 1

### Requirement: Cached last healthy run estimate

When `backup_keep_local` is `0`, holo SHALL save non-secret per-host run size and stack/app metadata in `backup-last-run.toml` beside the config file (mode `0600`, atomic symlink-safe write) after a healthy run and before `remote::maintain` deletes local runs. When `backup_dir` holds a healthy local run for this host, holo SHALL use it; otherwise it SHALL fall back to `backup-last-run.toml` (ignoring corrupt or symlinked files with a warning) without invoking `rclone`.

#### Scenario: Estimate survives empty backup_dir under zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, an earlier healthy run for this host had a 250.0 GiB archive of `plex` and was removed locally after verified upload so `backup_dir` is empty, and `backup_min_free` is `100G`
- **WHEN** `backup_dir` has 300.0 GiB free and the user runs `holo backup create --dry-run` or `holo backup create`
- **THEN** holo uses the cached 250.0 GiB estimate without invoking `rclone`, reports the estimated run size and 50.0 GiB left after the run, and skips the backup because 50.0 GiB is below `backup_min_free`

#### Scenario: Data filesystem is unavailable when backup_dir is empty under zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, an earlier healthy run archived `plex` and was removed locally after verified upload so `backup_dir` is empty (while `backup-last-run.toml` holds its metadata), and `data_dir` is missing or empty
- **WHEN** the user runs `holo backup create`
- **THEN** holo reports that no app has a data folder and names the cached earlier run, stops no container, writes no run, and exits with 1

## MODIFIED Requirements

### Requirement: Preserve earlier app data when all selected app folders are missing

holo SHALL refuse if all selected app folders are missing and this host's newest healthy local or cached run archived any of them. Recreated folders count as present. holo SHALL refuse if the config file is missing and a healthy local run recorded a stack. For a missing config file, a real run SHALL first recover `backup-stopped` containers before reading `backup_dir`. holo SHALL stop before free space checks, creating `backup_dir`, writing a run or retention. A dry run SHALL warn and exit 0.

#### Scenario: Data filesystem is unavailable

- **GIVEN** the newest healthy local run for this host holds an archive for `plex`, and `data_dir` is missing or empty
- **WHEN** the user runs `holo backup create`
- **THEN** holo reports that no app has a data folder and names the earlier run, exits with 1, and preserves earlier runs

#### Scenario: Missing data in a dry run

- **GIVEN** the newest healthy local run for this host holds an archive for `plex`, and no selected app has a data folder
- **WHEN** the user runs `holo backup create plex --dry-run`
- **THEN** holo warns `the run would fail` and names the earlier run, lists no stop, upload or removal, and exits with 0 unless planning fails for an app

#### Scenario: First run or earlier run with only configuration

- **GIVEN** no selected app has a data folder, and this host has no earlier healthy local or cached run, or that run holds only configuration
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes a healthy run with only the config archive

#### Scenario: One of two app folders is missing

- **GIVEN** the newest healthy local run for this host holds archives of `plex` and `caddy`, and only `caddy` still has a data folder
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `plex` has no data folder and writes a healthy run with the config and `caddy` archives

#### Scenario: Config file is missing

- **GIVEN** the config file is missing, the newest healthy local run for this host recorded a registered stack, and there is no `backup-stopped` journal
- **WHEN** the user runs `holo backup create`
- **THEN** holo names the missing file and the earlier run, exits with 1 before writing any files, and preserves earlier runs
- **AND** holo suggests mounting the filesystem, restoring the config with `holo restore <time> --config`, or writing a new config with `holo config set` or `holo stack add` if the user removed it on purpose

#### Scenario: Missing config file after an interrupted run

- **GIVEN** the config file is missing, the newest healthy local run for this host recorded a registered stack, and `backup-stopped` lists a stopped container
- **WHEN** the user runs `holo backup create`
- **THEN** holo starts the container and removes `backup-stopped` before it reports the missing config file and exits with 1
- **AND** holo preserves earlier runs and writes no new run

#### Scenario: Missing config file and unreadable backup_dir after an interrupted run

- **GIVEN** the config file is missing, `backup_dir` is unreadable, and `backup-stopped` lists a stopped container
- **WHEN** the user runs `holo backup create`
- **THEN** holo starts the container and removes `backup-stopped`
- **AND** holo then reports the `backup_dir` error and exits with 1

#### Scenario: Missing config file that set backup_dir

- **GIVEN** the missing config file set `backup_dir` or `hostname`, and no healthy run of this host is in the `backup_dir` that applies without it
- **WHEN** the user runs `holo backup create`
- **THEN** holo finds no earlier run and writes a new run in the `backup_dir` that applies without the file

#### Scenario: Missing config file in a dry run

- **GIVEN** the config file is missing and the newest healthy local run for this host recorded a registered stack
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo warns `the run would fail: <message>` with the same message as a real run, lists no stop, upload or removal, and exits with 0

#### Scenario: Existing config file has no registered stacks

- **GIVEN** the config file exists and has no registered stack, and the newest healthy local run for this host recorded one or more stacks
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes a healthy run with only the config archive

### Requirement: Local retention

After each `holo backup create` that writes a run, and after `holo backup upload`, holo SHALL keep the newest `backup_keep_local` healthy runs of this host in `backup_dir` (runs whose manifest marks every archive complete), and every run and `.partial` folder newer than the oldest of them. Older runs and `.partial` folders whose names are run times are candidates for deletion. With fewer healthy runs of this host, holo SHALL delete nothing. For `backup_keep_local` `0`, see Zero local retention.

#### Scenario: Old runs removed

- **GIVEN** `backup_keep_local` is `2`, no `backup_remote`, and the healthy runs `20261201T030000Z`, `20261202T030000Z` and `20261203T030000Z`
- **WHEN** `holo backup create` writes the healthy run `20261204T030000Z`
- **THEN** holo removes `20261201T030000Z` and `20261202T030000Z`, logs `· removed run <name>` for each, and keeps the two newest runs

#### Scenario: Failed runs do not count

- **GIVEN** `backup_keep_local` is `2`, and the runs `20261201T030000Z` (healthy) and `20261202T030000Z` (failed: 1)
- **WHEN** `holo backup create` writes the failed run `20261203T030000Z`
- **THEN** holo removes nothing, because only one run is healthy

#### Scenario: Old interrupted run

- **GIVEN** `backup_keep_local` is `1`, a folder `20261201T030000Z.partial`, and the healthy run `20261202T030000Z`
- **WHEN** `holo backup create` writes the healthy run `20261203T030000Z`
- **THEN** holo removes the `.partial` folder and `20261202T030000Z`

#### Scenario: Other folders stay

- **GIVEN** `backup_dir` holds a folder `keep-me` and a file `notes.txt`
- **WHEN** retention runs
- **THEN** holo leaves both in place

### Requirement: Local retention in the dry run

A dry run SHALL list the local removals that the real run would make and SHALL delete nothing. A plan with a failed app SHALL count as an unhealthy new run, so it pushes out no healthy run. With `backup_remote` set, it SHALL say that the removals depend on a successful remote listing and uploads and SHALL run no rclone command; when `backup_keep_local` is `0`, a healthy plan SHALL also report that the new run will be removed locally after the remote listing and verified upload succeed.

#### Scenario: Preview local removals with a remote set

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` is set, and there is one older healthy local run of this host
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo names the older run as a local removal if the remote listing and uploads succeed, runs no rclone command, and leaves the older run in place

#### Scenario: Preview zero local retention with a remote set

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is set
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes that the run would be uploaded to `<backup_remote>/<host>` and that the new run would be removed locally after the remote listing and verified upload succeed, runs no rclone command, and deletes nothing

#### Scenario: Retention after a planning failure

- **GIVEN** `backup_keep_local` is `1`, one healthy local run of this host, and an app whose data folder is a link
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo lists no local removal, keeps the healthy run, and exits with 1

### Requirement: Runs that are not on the remote stay

While `backup_remote` is set, local retention SHALL delete a finished candidate run of this host only if it is uploaded or outside the remote window. If the host listing fails, holo SHALL delete no local run. Local retention SHALL keep and note each run whose manifest names another host. If finished local runs of this host in the remote window still need upload, holo SHALL warn once with that count and how many retention kept. Zero local retention uses confirmed remote runs.

#### Scenario: Upload failed

- **GIVEN** `backup_keep_local` is `2`, `backup_remote` set, and the upload of `20261201T030000Z` failed earlier
- **WHEN** a later `holo backup create` cannot upload it either
- **THEN** holo keeps `20261201T030000Z`, reports the pending upload count and the count kept from deletion, and ends the warning with “Run `holo backup upload` when the remote works.”

#### Scenario: Old interrupted run with a remote

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` set, a folder `20261201T030000Z.partial`, and the healthy run `20261202T030000Z`
- **WHEN** `holo backup create` writes a healthy run
- **THEN** holo removes the `.partial` folder, because it can never be uploaded, and does not warn about it

#### Scenario: Run of an old host name

- **GIVEN** `hostname` changed from `old` to `new`, and an old run whose manifest names `old`
- **WHEN** local retention runs
- **THEN** holo keeps that run and notes that it belongs to the host `old`

#### Scenario: Two catch-ups in a row

- **GIVEN** `backup_keep_local` is `1`, `backup_keep_remote` is `2`, and three healthy local runs that are not uploaded
- **WHEN** `holo backup create` runs twice with a working remote
- **THEN** holo uploads only the runs in the window, never uploads a run twice, and after each command keeps one local run and two uploaded runs

### Requirement: Space check before a backup

Before it stops any container or writes any archive, `holo backup create` SHALL estimate the size of the new run from the newest healthy run for this host in `backup_dir` (or `backup-last-run.toml` if none is local): the size of its `holo.tar.zst` plus the size of each selected app's archive in it. When the free space of `backup_dir` is smaller than that estimate, holo SHALL fail, name both sizes, and write no run. When it has no earlier run to estimate from, holo SHALL note so and go on.

#### Scenario: Disk too small

- **GIVEN** the newest healthy run holds a 380.0 GiB archive of `plex`, and `backup_dir` has 200.0 GiB free
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with an error that names 200.0 GiB free and about 380.0 GiB needed, stops no container, and writes no run

#### Scenario: Estimate in a dry run

- **GIVEN** an earlier healthy run in `backup_dir`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the estimated size of the run next to the free space of `backup_dir`

#### Scenario: Disk too small in a dry run

- **GIVEN** the estimate for the new run exceeds the free space of `backup_dir`
- **WHEN** the user runs `holo backup create --dry-run` and the rest of the preview succeeds
- **THEN** holo prints the free space and the estimate, with no space left after the run. It warns `the run would fail: backup_dir has <free> free, and the new run needs about <estimate>`, lists no stop, upload or removal, writes no run, and exits with 0

### Requirement: Archive progress

While holo archives an app, the progress line SHALL count the compressed bytes that holo has written. Its total SHALL be an estimate: the size of that app's complete archive in the newest healthy run for this host in `backup_dir` (or from `backup-last-run.toml` when no healthy run for this host is in `backup_dir`). Without such a run, the line SHALL show the bytes done and the speed only.

#### Scenario: First backup of an app

- **GIVEN** no earlier run in `backup_dir` or cached metadata holds an archive of `plex`
- **WHEN** holo archives `plex`
- **THEN** the progress line shows the bytes done and the speed, without a total

#### Scenario: Later backup

- **GIVEN** the newest healthy run holds a 38.2 GiB archive of `plex`
- **WHEN** holo archives `plex`
- **THEN** the progress line shows `of ~38.2 GiB`
