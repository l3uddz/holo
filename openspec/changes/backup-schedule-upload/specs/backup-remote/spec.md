# Spec Delta

## Purpose

Keeps a copy of each backup run on an rclone remote that the user sets up, such as Google Drive or S3, so the history survives the loss of the host, and lets the user list and download those runs.

## ADDED Requirements

### Requirement: Remote folder of a host

holo SHALL keep the runs of a host in `<backup_remote>/<host>/<run>`, where `<host>` is the host name that holo records in `manifest.toml`: the `hostname` preference, or else the kernel's host name. holo SHALL add a `/` between `backup_remote` and `<host>` unless `backup_remote` ends with `:` or `/`. holo SHALL read, change and delete only folders whose name is a run time inside the folder of its own host.

#### Scenario: Remote at its root

- **GIVEN** `backup_remote` is `holo_backup:` and the host name is `nuc`
- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** the run's files land in `holo_backup:nuc/20261201T030000Z`

#### Scenario: Remote with a path

- **GIVEN** `backup_remote` is `holo_backup:servers` and the host name is `nuc`
- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** the run's files land in `holo_backup:servers/nuc/20261201T030000Z`

### Requirement: rclone is needed

Every command that uses the remote SHALL run `rclone` from `PATH`. When `rclone` is missing, holo SHALL fail with an error that says to install rclone or unset `backup_remote`. When `backup_remote` is unset, `holo backup create` SHALL run no `rclone` command, and `holo backup upload`, `download` and `ls --remote` SHALL fail and say to set `backup_remote`.

#### Scenario: rclone missing

- **GIVEN** `backup_remote` is set and no `rclone` is on `PATH`
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and says to install rclone or unset `backup_remote`

#### Scenario: No remote set

- **WHEN** the user runs `holo backup create` without `backup_remote`
- **THEN** holo writes the run, applies local retention, and runs no `rclone` command

### Requirement: Upload a run

holo SHALL upload a run with `rclone copy <run folder> <remote run folder> --exclude /manifest.toml`, then `rclone copyto <run folder>/manifest.toml <remote run folder>/manifest.toml`, then `rclone check --one-way <run folder> <remote run folder>`. A run on the remote SHALL count as complete only when its `manifest.toml` is there. holo SHALL log `→ uploading <run>` before and `✓ uploaded <run>` after, and show rclone's own messages indented under the step.

#### Scenario: Run uploaded

- **GIVEN** `backup_remote` is set
- **WHEN** `holo backup create` writes the run `20261201T030000Z`
- **THEN** holo uploads every archive, then `manifest.toml`, checks the copy, and logs `✓ uploaded 20261201T030000Z`

#### Scenario: Interrupted upload

- **WHEN** holo stops during the upload of a run, before `manifest.toml` is on the remote
- **THEN** the run does not count as complete on the remote, and stays in `backup_dir`

### Requirement: Upload what is missing

After `holo backup create` writes a run, and when the user runs `holo backup upload`, holo SHALL upload each local run (not `.partial`) that is not complete on the remote, oldest first. When an upload fails, holo SHALL warn with the run and the error, go on with the next run, and exit with 1 at the end. A run that `holo backup create` wrote with failed apps SHALL be uploaded like any other run.

#### Scenario: Catch up after a failed upload

- **GIVEN** the upload of `20261201T030000Z` failed, and the remote works again
- **WHEN** `holo backup create` writes `20261202T030000Z`
- **THEN** holo uploads `20261201T030000Z`, then `20261202T030000Z`

#### Scenario: Upload by hand

- **GIVEN** two local runs that are not on the remote
- **WHEN** the user runs `holo backup upload`
- **THEN** holo uploads both, makes no new run, applies local and remote retention, and exits with 0

#### Scenario: Nothing to upload

- **WHEN** the user runs `holo backup upload` and every local run is complete on the remote
- **THEN** holo notes `· every run is on the remote` and exits with 0

### Requirement: Remote retention

After the uploads of `holo backup create` or `holo backup upload`, holo SHALL keep the newest `backup_keep_remote` complete runs in the folder of its host, and every run folder newer than the oldest of them. It SHALL delete each older run folder with `rclone purge`, including folders without `manifest.toml`, and log `· removed run <name> from the remote` for each. When fewer runs are complete on the remote, it SHALL delete nothing.

#### Scenario: Old remote runs removed

- **GIVEN** `backup_keep_remote` is `14` and 15 complete runs on the remote
- **WHEN** `holo backup create` uploads a 16th run
- **THEN** holo purges the two oldest run folders of its host, and no folder of another host

### Requirement: List remote runs

`holo backup ls --remote [--host <host>]` SHALL print one line per run folder of the host on the remote to stdout, newest first, with the run name, `complete` or `incomplete`, and its total size. `--host` SHALL choose the folder of another host.

#### Scenario: Remote runs listed

- **GIVEN** two complete runs on the remote and one without `manifest.toml`
- **WHEN** the user runs `holo backup ls --remote`
- **THEN** stdout lists the three runs, and marks the one without `manifest.toml` `incomplete`

### Requirement: Download a run

`holo backup download <run|latest> [--host <host>]` SHALL copy a complete run from the remote into `backup_dir` as `<run>.partial`, check it as `holo backup verify` does, and then rename it to `<run>`. `latest` SHALL mean the newest complete run on the remote. `--host` SHALL download from the folder of another host, such as the old host before a restore on a new one. holo SHALL refuse a run that exists in `backup_dir` already, and a run that is not complete on the remote.

#### Scenario: Restore an older run

- **GIVEN** the run `20261120T030000Z` is only on the remote
- **WHEN** the user runs `holo backup download 20261120T030000Z`
- **THEN** holo copies it into `backup_dir`, verifies it, logs `✓ downloaded 20261120T030000Z`, and `holo restore 20261120T030000Z` can use it

#### Scenario: Damaged download

- **WHEN** a downloaded archive does not match its SHA-256 in the manifest
- **THEN** holo fails, names the archive, and leaves the folder as `<run>.partial`

### Requirement: Remote commands take the backup lock

`holo backup upload` and `holo backup download` SHALL take the backup lock as `holo backup create` does, and fail at once when another command holds it. `holo backup ls --remote` SHALL not take it.

#### Scenario: Upload during a backup

- **GIVEN** `holo backup create` is running
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and reports that the backup lock is held

### Requirement: rclone output

holo SHALL never print rclone's configuration. It SHALL pass rclone the run folders and the remote paths only, and leave the credentials in rclone's own configuration.

#### Scenario: Credentials stay in rclone

- **WHEN** holo uploads a run
- **THEN** no rclone command line that holo runs or logs holds a token or password
