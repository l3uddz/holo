# Spec Delta

## MODIFIED Requirements

### Requirement: Run folder

holo SHALL name a run after its start time in UTC, as `YYYYMMDDTHHMMSSZ`, and write it as `<name>.partial` until the run ends. It SHALL then rename it to its name. Run folders SHALL have mode 0700 and their files mode 0600. holo SHALL delete a run only as "Local retention" says. `holo backup ls`, `verify` and `restore` SHALL treat a `.partial` folder as incomplete.

#### Scenario: Interrupted run

- **WHEN** holo is killed while it writes a run
- **THEN** the run folder keeps its `.partial` name, and `holo backup ls` lists it as incomplete

### Requirement: Dry run

With `--dry-run`, `holo backup create` SHALL print whether it would use a snapshot, a stop or neither, and why; each app with its folder, its exclude patterns and their sources, and the containers it would stop; the skipped apps; the warnings; and the free space of `backup_dir`. It SHALL make no snapshot, stop no container, and write no run folder.

#### Scenario: Plan only

- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the plan, runs no `docker stop` and no `btrfs` command, and creates no run folder

#### Scenario: Retention and upload in the plan

- **GIVEN** `backup_keep_local` is `2`, three complete runs in `backup_dir`, and `backup_remote` set
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes that the run would be uploaded to the remote, and lists the two oldest runs as runs a complete run would remove, and runs no `rclone` command that changes the remote

## ADDED Requirements

### Requirement: Local retention

After each `holo backup create` that writes a run, holo SHALL keep the newest `backup_keep_local` complete runs in `backup_dir`, and every run and `.partial` folder newer than the oldest of them. It SHALL delete every older run and `.partial` folder whose name is a run time. When `backup_dir` holds fewer complete runs than `backup_keep_local`, it SHALL delete nothing. A dry run SHALL delete nothing.

#### Scenario: Old runs removed

- **GIVEN** `backup_keep_local` is `2`, no `backup_remote`, and the complete runs `20261201T030000Z`, `20261202T030000Z` and `20261203T030000Z`
- **WHEN** `holo backup create` writes the complete run `20261204T030000Z`
- **THEN** holo removes `20261201T030000Z` and `20261202T030000Z`, logs `· removed run <name>` for each, and keeps the two newest runs

#### Scenario: Failed runs do not count

- **GIVEN** `backup_keep_local` is `2`, and the runs `20261201T030000Z` (complete) and `20261202T030000Z` (failed: 1)
- **WHEN** `holo backup create` writes the failed run `20261203T030000Z`
- **THEN** holo removes nothing, because only one run is complete

#### Scenario: Other folders stay

- **GIVEN** `backup_dir` holds a folder `keep-me` and a file `notes.txt`
- **WHEN** retention runs
- **THEN** holo leaves both in place

### Requirement: Runs that are not on the remote stay

While `backup_remote` is set, local retention SHALL never delete a run that is not complete on the remote. holo SHALL warn once with the number of runs it kept for that reason, and say to run `holo backup upload`.

#### Scenario: Upload failed

- **GIVEN** `backup_keep_local` is `2`, `backup_remote` set, and the upload of `20261201T030000Z` failed earlier
- **WHEN** a later `holo backup create` cannot upload either
- **THEN** holo keeps `20261201T030000Z` and every newer run, and warns that it kept runs that are not on the remote

### Requirement: Retention failures

When holo cannot delete a run, it SHALL warn with the run and the error, go on with the other runs, and exit with 1 at the end, even when the run itself was complete.

#### Scenario: Run that can't be deleted

- **GIVEN** an old run that holo has no permission to delete
- **WHEN** retention runs
- **THEN** holo warns and names the run, removes the other old runs, and exits with 1
