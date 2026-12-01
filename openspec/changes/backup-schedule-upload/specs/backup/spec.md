# Spec Delta

## MODIFIED Requirements

### Requirement: Back up the host

`holo backup create [<address>…]` SHALL write one run: a folder in `backup_dir` that holds `holo.tar.zst`, one `apps/<name>.tar.zst` for each app it covers, and `manifest.toml`. Without an address, the run SHALL cover supported apps in every registered stack. With addresses (`name` or `stack/name`), it SHALL cover only those services. Every run SHALL include `holo.tar.zst`. holo SHALL exit with 0 when every archive was written and every upload and deletion succeeded.

#### Scenario: Full run

- **GIVEN** the registered stacks `infra`, with `dockflare`, and `media`, with `plex`, and the folders `/opt/dockflare` and `/opt/plex`
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes `holo.tar.zst`, `apps/dockflare.tar.zst`, `apps/plex.tar.zst` and `manifest.toml` in a new run folder, and exits with 0

#### Scenario: One app

- **WHEN** the user runs `holo backup create plex`
- **THEN** the run holds `holo.tar.zst` and `apps/plex.tar.zst`, and no other app archive

#### Scenario: Unknown address

- **WHEN** the user runs `holo backup create nope`
- **THEN** holo names the address and writes no run

#### Scenario: Retention fails after a good run

- **GIVEN** no `backup_remote`, and an old run that holo cannot delete
- **WHEN** `holo backup create` writes every archive
- **THEN** holo warns and names the old run, and exits with 1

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

#### Scenario: Retention in the plan

- **GIVEN** `backup_keep_local` is `2`, no `backup_remote`, and three healthy runs in `backup_dir`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo lists the two oldest runs as runs that a healthy run would remove, and deletes nothing

#### Scenario: Remote in the plan

- **GIVEN** `backup_remote` is set
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes that the run would be uploaded to `<backup_remote>/<host>`, and runs no `rclone` command

## ADDED Requirements

### Requirement: Local retention

After each `holo backup create` that writes a run, and after `holo backup upload`, holo SHALL keep the newest `backup_keep_local` healthy runs in `backup_dir` (runs whose manifest marks every archive complete), and every run and `.partial` folder newer than the oldest of them. Older runs and `.partial` folders whose names are run times are candidates for deletion. With fewer healthy runs, holo SHALL delete nothing. A dry run SHALL delete nothing.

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

### Requirement: Runs that are not on the remote stay

While `backup_remote` is set, local retention SHALL delete a finished candidate run of this host only when it is uploaded, or when it is outside the remote window. It SHALL keep every other such run, warn once with their number, and say to run `holo backup upload`. When the remote listing failed, holo SHALL delete no local run. Local retention SHALL never delete a run whose manifest names another host, and SHALL note each such run once.

#### Scenario: Upload failed

- **GIVEN** `backup_keep_local` is `2`, `backup_remote` set, and the upload of `20261201T030000Z` failed earlier
- **WHEN** a later `holo backup create` cannot upload it either
- **THEN** holo keeps `20261201T030000Z`, and warns that it kept a run that is not on the remote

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

### Requirement: Retention failures

When holo cannot delete a run, it SHALL warn with the run and the error, go on with the other runs, and exit with 1 at the end.

#### Scenario: Run that can't be deleted

- **GIVEN** an old run that holo has no permission to delete
- **WHEN** retention runs
- **THEN** holo warns and names the run, removes the other old runs, and exits with 1

