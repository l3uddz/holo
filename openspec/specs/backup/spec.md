# backup Specification

## Purpose

Define how `holo backup` saves the host preferences and stacks and each app's folder in `data_dir` as one archive per app, consistent through a btrfs snapshot or a stop of the app's containers, fast through parallel reads and multithreaded compression, with excludes from files, labels and the command line, and how it lists and verifies finished runs.

## Requirements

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

### Requirement: App names

An app name SHALL be one UTF-8 service folder name of at most 228 bytes, with no colon or control character. Service discovery excludes hidden folders and `lost+found`. In a run without addresses, holo SHALL warn and skip apps with unsupported names. If an address uses an unsupported name, holo SHALL report the reason and write no run.

#### Scenario: Unsupported service folder name

- **GIVEN** the registered stack `media` contains `my_app` and `bad:name`, each with a data folder
- **WHEN** the user runs `holo backup create`
- **THEN** holo archives the data of `my_app`, warns that it skips `bad:name`, and includes both service folders in the config archive

### Requirement: Run folder

holo SHALL name a run after its start time in UTC, as `YYYYMMDDTHHMMSSZ`, and write it as `<name>.partial` until the run ends. It SHALL then rename it to its name. Run folders SHALL have mode 0700 and their files mode 0600. holo SHALL delete a run only when asked with `holo backup rm` or as "Local retention" says. `holo backup ls`, `show`, `verify` and `restore` SHALL treat a `.partial` folder as incomplete.

#### Scenario: Interrupted run

- **WHEN** holo is killed while it writes a run
- **THEN** the run folder keeps its `.partial` name, and `holo backup ls` lists it as incomplete

### Requirement: Manifest

`manifest.toml` SHALL record format 1, holo version, run time, host, `data_dir`, `stacks_dir`, and stack paths. Per archive it SHALL record kind, name, stack, mode, SHA-256, size, bytes read, file and warning counts, patterns with sources, skipped stack files, status, and error. Valid modes are `snapshot`, `stopped`, `live` and `unavailable`. holo SHALL reject newer formats and invalid app or stack names.

#### Scenario: Newer format

- **GIVEN** a run whose manifest has format version 2
- **WHEN** the user runs `holo backup verify` or `holo restore` on it
- **THEN** holo fails and says that a newer holo wrote the run

### Requirement: Backup folder checks

Before a run, holo SHALL create `backup_dir` with mode 0700 when it is missing. It SHALL refuse a `backup_dir` that is inside `data_dir`, inside a registered stack, or inside the folder of the config file, compared as real paths, and write no run.

#### Scenario: Backup folder in the data folder

- **GIVEN** `data_dir` is `/opt` and `backup_dir` is `/opt/backups`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails, names both preferences, and writes no run

### Requirement: App data folders and registered stacks

For every registered app with a valid name, holo SHALL compare the real path of `<data_dir>/<name>` with each registered stack's real path. It SHALL refuse an app folder that equals, is inside, or contains a stack folder, even with addresses or in a dry run. On overlap, holo SHALL name both folders, tell the user to set `data_dir` outside the stacks and move the app data, and exit with 1 before writing a run, stopping a container, or applying retention.

#### Scenario: App folder equals a stack folder

- **GIVEN** `data_dir` is `/opt`, the app `alpha` is registered, and a registered stack is at `/opt/alpha`
- **WHEN** the user runs `holo backup create`
- **THEN** holo exits with 1, reports the overlap, and writes no run

#### Scenario: Data directory inside a stack

- **GIVEN** the stack `media` is at `/srv/media`, contains the registered app `alpha`, and `data_dir` is `/srv/media/data`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo exits with 1 and reports that `/srv/media/data/alpha` overlaps `/srv/media`

#### Scenario: Dangling link to app data

- **GIVEN** the registered apps `alpha` and `beta` have no folder in a stack, and `<data_dir>/alpha` is a link to a missing folder
- **WHEN** the user runs `holo backup create beta --dry-run`
- **THEN** holo compares the real parent folder of `alpha` joined with its name, plans `beta`, and exits with 0; a run of every app fails only `alpha`

#### Scenario: Stack inside the data directory outside all app folders

- **GIVEN** `data_dir` is `/opt`, `media` is registered at `/opt/stacks/media`, and the registered app `alpha` has data in `/opt/alpha`
- **WHEN** the user runs `holo backup create`
- **THEN** holo accepts the layout because the stack shares no app folder

### Requirement: Protected folders inside run folders

For `holo backup create`, `upload`, `download`, and `rm`, holo SHALL refuse a layout where the real path of `data_dir`, the configuration folder or a registered stack is inside a run folder under `backup_dir`, including a `.partial` run. It SHALL name the protected folder, the run folder and `backup_dir`. A protected folder under another child of `backup_dir` is allowed.

#### Scenario: Stack in a run folder

- **GIVEN** `backup_dir` is `/srv/backups` and the registered stack `media` is at `/srv/backups/20000101T000000Z.partial`
- **WHEN** the user runs `holo backup create` or `holo backup rm 20000101T000000Z.partial`
- **THEN** holo refuses the layout, explains that it removes old run folders, tells the user to move the stack or change `backup_dir`, and deletes nothing

### Requirement: Registered stacks must be available

If a registered folder holds no service, base `compose.yml`, or `.holo-stack`, holo SHALL fail before writing a run or applying retention. Backup creation and its dry run SHALL exit with 1 if holo cannot check a visible stack entry for `compose.yml`, or if that entry, its `compose.yml`, or its `compose.local.yml` links to a missing target. holo SHALL refuse a backup if a registered stack lies inside another registered stack.

#### Scenario: Registered stack is unavailable

- **GIVEN** a registered stack's filesystem is missing and its folder is empty
- **WHEN** the user runs `holo backup create`
- **THEN** holo names the stack and path, suggests mounting the filesystem or running `holo stack rm <name>`, and preserves earlier runs

#### Scenario: Folder in a stack is unreadable

- **GIVEN** holo cannot enter a folder directly inside a registered stack
- **WHEN** the user runs `holo backup create` or its dry run
- **THEN** holo reports `cannot check the services of stack folder <root>` and the error reading `compose.yml`, exits with 1, and preserves earlier runs
- **AND** holo skips `lost+found` when checking folders

#### Scenario: Stack entry or its Compose file links to a missing target

- **GIVEN** a visible entry directly inside a registered stack, its `compose.yml`, or its `compose.local.yml` links to a missing target
- **WHEN** the user runs `holo backup create` or its dry run
- **THEN** holo reports `<path> is a link to a missing target, so holo cannot check it; mount its target or remove the link`
- **AND** holo exits with 1 before taking a snapshot, stopping containers, writing a run or applying retention

#### Scenario: Registered stack inside another registered stack

- **GIVEN** the registry lists `media` at `/srv/media` and `inner` at `/srv/media/x/inner`
- **WHEN** the user runs `holo backup create` or its dry run
- **THEN** holo names both stacks and their paths and suggests moving `inner` out or running `holo stack rm inner`. It exits with 1 before writing a run or applying retention.

### Requirement: App data

An app is one service with data in `<data_dir>/<name>`. holo SHALL archive paths relative to that folder and include disabled services. It SHALL note missing data folders and fail any app whose data folder is a symlink. Once per run it SHALL warn for each named volume and each bind source under `data_dir` outside all app folders.

#### Scenario: Service without data

- **GIVEN** the service `autoheal` and no folder `/opt/autoheal`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `autoheal` has no data folder, and writes no archive for it

#### Scenario: Named volume

- **GIVEN** a service whose Compose file mounts the named volume `cache`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns that the volume `cache` is not backed up, and finishes the run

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

### Requirement: Config archive

`holo.tar.zst` SHALL hold the config file, `env.toml` when it exists, and the files of every registered stack, including `.env`, `.holo-stack`, `.disabled` and `compose.local.yml`, and SHALL exclude the generated `.compose.auto*.yml` files and their former names `compose.auto*.yml` in the stack root. holo SHALL write it first, as the user. holo SHALL skip a stack file that the user can't read with a warning that names it, and list it in the manifest.

#### Scenario: Unreadable stack file

- **GIVEN** a file in a stack folder that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file, leaves it out of `holo.tar.zst`, lists it in the manifest, and finishes the run

#### Scenario: Config archive written

- **WHEN** holo finishes the config archive
- **THEN** it logs `✓ archived the config and stacks (<size>)` with the size in the units of `holo backup ls`

#### Scenario: Unreadable stack file with a name that is not UTF-8

- **GIVEN** a file whose name holds the byte `0xE9`, in a stack folder, that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file with U+FFFD in place of that byte, lists it in the manifest the same way, and finishes the run

### Requirement: Snapshot

When `data_dir` is the root of a btrfs subvolume that the user owns, `btrfs` is on `PATH`, and the filesystem is mounted with `user_subvol_rm_allowed`, holo SHALL run `btrfs subvolume snapshot -r <data_dir> <data_dir>/.holo-snapshot-<time>` as the user and read every app from it. When a condition fails or the snapshot command fails, holo SHALL note why and stop per app instead.

#### Scenario: Snapshot run

- **GIVEN** a usable btrfs `data_dir`
- **WHEN** the user runs `holo backup create`
- **THEN** holo makes one read-only snapshot, reads every app from it, stops no container, and records the mode `snapshot`

#### Scenario: Mount option missing

- **GIVEN** `data_dir` is a btrfs subvolume, but the filesystem is mounted without `user_subvol_rm_allowed`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that the mount option is missing and stops per app

### Requirement: Snapshot removal

After the apps, even after failure or interruption, holo SHALL run `btrfs property set -ts <snapshot> ro false` and `btrfs subvolume delete <snapshot>`. On btrfs it SHALL remove stale `.holo-snapshot-<time>` subvolume roots, named with a run time, before planning any backup or restore, under the lock after journal recovery and the helper sweep. A dry run SHALL report stale snapshots and leave them in place. If removal fails, holo SHALL name the snapshot, print both commands and exit with 1.

#### Scenario: Snapshot left by a killed run

- **GIVEN** `/opt/.holo-snapshot-20261130T010000Z` from a run that was killed
- **WHEN** the user runs `holo backup create`
- **THEN** holo deletes it with a note before it makes its own snapshot

#### Scenario: Stale snapshot removal fails

- **GIVEN** `data_dir` contains a stale snapshot that holo cannot delete
- **WHEN** the user runs `holo backup create --live`
- **THEN** holo names the snapshot, prints both cleanup commands, and exits with 1 before the backup starts

#### Scenario: Missing btrfs tool

- **GIVEN** btrfs `data_dir` contains a stale snapshot and `btrfs` is absent from `PATH`
- **WHEN** the user runs `holo backup create`
- **THEN** holo names the snapshot and the missing tool and exits before planning

#### Scenario: Preview stale snapshot removal

- **GIVEN** `data_dir` contains a stale snapshot
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo reports the snapshot and leaves it in place, and warns instead of failing when `btrfs` is absent from `PATH`

#### Scenario: Subvolume holo didn't make

- **GIVEN** `data_dir` contains the subvolume `.holo-snapshot-mine`, whose name holds no run time
- **WHEN** the user runs `holo backup create`
- **THEN** holo leaves it alone

### Requirement: Backup helper errors

When the backup helper fails an app, the warning and the manifest's `error` SHALL hold the helper's message without holo's log icons, and SHALL name the folder in the app, never the path inside the temporary snapshot. If the helper fails on an empty subvolume folder in the snapshot, the error SHALL say that the snapshot cannot read the nested subvolume. The message SHALL tell the user to exclude the folder with a backup rule or `--exclude`.

#### Scenario: Nested subvolume

- **GIVEN** a usable snapshot and an empty subvolume folder at `/opt/plex/cache` that no rule excludes
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns `! app plex failed: the backup helper failed (exit status: 1): /opt/plex/cache is a nested subvolume, which the snapshot can't read; exclude it with a backup rule or --exclude`
- **AND** the manifest's `error` for `plex` ends with the same text

#### Scenario: Folder with inode 2 in a live or stopped read

- **GIVEN** an app contains a readable folder with inode 2 on the same mount as the app, and no rule excludes it
- **WHEN** holo backs up the app in live or stopped mode
- **THEN** holo archives the folder and its contents and the app backup succeeds

### Requirement: App on its own subvolume

When a snapshot is available and an app's folder is a mount point, contains a mount point or is a subvolume root of its own, holo SHALL note `<path> has its own subvolume or a mount in it; stopping the app` and use stop mode. When the snapshot holds an empty subvolume folder deeper inside an app, that app SHALL fail, naming the path. If an exclusion matches that folder, holo SHALL archive the folder empty and continue backing up the app.

#### Scenario: App folder is a subvolume

- **GIVEN** a usable snapshot and `/opt/plex` is a subvolume of its own
- **WHEN** the user runs `holo backup create`
- **THEN** holo reads the other apps from the snapshot and backs up `plex` with a stop

### Requirement: Stop per app

Without a snapshot, holo SHALL stop, archive and restart one app at a time. It SHALL stop running containers with writable binds in the app folder, except those with `holo.backup.stop: "false"`, and their namespace dependents. It SHALL start providers first. Container discovery or stop failures SHALL fail the affected app. holo SHALL try the remaining apps.

A selected container that uses `--rm` or is paused SHALL fail the app before any stop, also in a dry run.

#### Scenario: Stop and start

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo runs `docker stop` for `plex`, writes `apps/plex.tar.zst`, runs `docker start` for `plex`, and records the mode `stopped`

#### Scenario: Stop and start under the step

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** holo backs up `plex`
- **THEN** it logs `→ archiving plex (stopped)`, then the `stopping` and `starting` detail lines under it, then `✓ archived plex (<size>)`

#### Scenario: Shared network namespace

- **GIVEN** the container `vpn` binds `/opt/vpn` and the container `client` uses `network_mode: service:vpn`
- **WHEN** holo backs up `vpn` without a snapshot
- **THEN** holo stops `client`, then `vpn`, and after the archive starts `vpn`, then `client`

#### Scenario: Container that never stops

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has the label `holo.backup.stop: "false"`
- **WHEN** holo backs up `plex` without a snapshot
- **THEN** holo doesn't stop `tunnel`

#### Scenario: Docker removes a selected container when it stops

- **GIVEN** `job` runs with `--rm` and has a writable bind in `plex`, and another app can be archived
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `job`, fails `plex` at the `stop` stage without stopping any of its containers, archives the other app, and exits with 1

#### Scenario: Paused container

- **GIVEN** the paused container `worker` has a writable bind in `plex`, and another app can be archived
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `worker`, says that Docker resumes a paused container to stop it, fails `plex` without stopping any of its containers, archives the other app, and exits with 1

### Requirement: Resolve bind sources in stop mode

In stop mode, holo SHALL resolve links in each writable bind source before comparing it with the app folder. When holo cannot enter a folder of the source, it SHALL resolve the path up to that folder and keep the rest as written. A source that is a link holo cannot resolve SHALL be an error, except a dangling link, which SHALL resolve to its real parent folder joined with its name, so that it fails only its own app.

#### Scenario: Bind through a link and a closed folder

- **GIVEN** `alias` links to the app folder `db`, holo cannot enter `db/private`, and a running container binds `alias/private/writer` writable
- **WHEN** the backup runs in stop mode
- **THEN** holo stops that container

#### Scenario: Dangling bind source

- **GIVEN** the app `alpha` has a running container whose bind source `<data_dir>/alpha` is now a link to a missing folder, and the app `beta` has its own container and data
- **WHEN** the user runs `holo backup create`
- **THEN** `alpha` fails, holo stops and starts the container of `beta` and archives `beta`, and holo exits with 1

### Requirement: Broad binds during stop per app

If a container has a writable bind of all of `data_dir` or a parent, that bind alone SHALL leave the container running. For each such container, holo SHALL warn once per run when it has no writable bind in the app folder. A read-only broad bind SHALL get no warning. A writable bind in the app folder SHALL follow the normal stop rules even when the container also has a broad bind.

#### Scenario: Container with both broad and app binds

- **GIVEN** a running container has a writable bind of `/opt` and another of `/opt/plex/config`
- **WHEN** holo backs up `plex` without a snapshot
- **THEN** holo stops and restarts that container

### Requirement: Live backup

With `--live`, holo SHALL make no snapshot, stop no container, read the live folders, and record the mode `live`.

#### Scenario: Live run

- **GIVEN** a host that supports snapshots and has no stale snapshots
- **WHEN** the user runs `holo backup create --live`
- **THEN** holo runs no `btrfs` command and no `docker stop`

### Requirement: Containers come back

holo SHALL journal planned stops in `backup-stopped` beside config and restart them after failure or caught SIGINT/SIGTERM/SIGHUP (keeping inherited ignores), reporting other errors before exit 130; a second signal (except repeated SIGHUP) exits at once, keeping the journal with a rerun hint. Before planning backup or restore, it SHALL try each ID, skip missing ones, warn and keep only failed IDs, ask to fix Docker errors and rerun, and remove it on full recovery. Dry runs leave it alone.

#### Scenario: Ctrl-C during a stop

- **GIVEN** holo stopped `plex` to back it up
- **WHEN** the user presses Ctrl-C
- **THEN** holo stops its helper, starts `plex`, keeps the run as `.partial`, and exits with 130

#### Scenario: Second signal escalates a stuck cleanup

- **GIVEN** a backup or restore received a first SIGINT while stopping or restarting containers and cleanup is still waiting on Docker
- **WHEN** a second SIGINT arrives
- **THEN** holo force-stops active helpers, keeps `backup-stopped`, prints a hint to rerun `holo backup create` or `holo restore` to restart stopped containers, and exits immediately with 130

#### Scenario: Inherited SIGHUP ignore is preserved

- **GIVEN** `holo backup create` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` arrives during the backup
- **THEN** holo ignores `SIGHUP` and completes the backup normally

#### Scenario: Killed during a stop

- **GIVEN** holo was killed after it stopped `plex`, so `backup-stopped` lists `plex`
- **WHEN** the user next runs `holo backup create` or `holo restore`
- **THEN** holo first starts `plex` with a note

### Requirement: Exclusions

holo SHALL leave out of an app's archive the paths that match the union of the `exclude` list in `<stack>/<name>/backup.toml`, the lines of the label `holo.backup.exclude` as the container gets them, and each `--exclude`. Patterns SHALL use `.gitignore` syntax relative to the app's folder. An excluded folder SHALL stay in the archive as an empty folder. holo SHALL reject an invalid pattern before any snapshot or stop, and record each pattern with its source in the manifest.

#### Scenario: Patterns from three places

- **GIVEN** `media/plex/backup.toml` with `exclude = ["Cache/"]`, the label `holo.backup.exclude: "*.log"` on the `plex` service, and `--exclude Transcode/`
- **WHEN** the user runs `holo backup create plex --exclude Transcode/`
- **THEN** `apps/plex.tar.zst` holds the `Cache/` and `Transcode/` folders empty, and no `.log` file

#### Scenario: Pattern without a slash

- **GIVEN** the pattern `*.tmp`
- **WHEN** holo backs up an app with `a.tmp` and `x/y/b.tmp`
- **THEN** the archive holds neither file

#### Scenario: Dollar sign in an exclude label

- **GIVEN** the label `holo.backup.exclude: "/$$RECYCLE.BIN/"` on a service that binds the app folder, which holds `$RECYCLE.BIN/sample`
- **WHEN** the user runs `holo backup create`
- **THEN** the archive holds `$RECYCLE.BIN` as an empty folder without `sample`, and the manifest records the pattern `/$RECYCLE.BIN/`

### Requirement: Skip an app

holo SHALL leave out an app whose `backup.toml` has `skip = true`, or whose service carries the label `holo.backup.skip: "true"`, with a note. An address named on the command line SHALL override the skip.

#### Scenario: Skipped app

- **GIVEN** `media/cache/backup.toml` with `skip = true`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `cache` is skipped, and writes no archive for it

#### Scenario: Named address

- **WHEN** the user runs `holo backup create cache`
- **THEN** holo backs up `cache` and notes that it overrides the skip

### Requirement: Backup settings file

`<stack>/<name>/backup.toml` SHALL be optional and hold only `skip`, a boolean, and `exclude`, a list of strings. For a supported app name, holo SHALL fail on an unknown key or a wrong type, naming the file, before any snapshot or stop.

For a supported app name, holo SHALL use the default rules if the file is absent. If the file links to a missing target, backup creation and its dry run SHALL fail.

#### Scenario: Unknown key

- **GIVEN** `backup.toml` with `exclude_dirs = ["x"]`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails, names the file and the key, and changes nothing

#### Scenario: Backup settings file links to a missing target

- **GIVEN** `backup.toml` for a service with a supported app name links to a missing target
- **WHEN** the user runs `holo backup create` or its dry run
- **THEN** holo reports `<file> is a link to a missing target, so holo cannot read it; mount its target or remove the link`
- **AND** holo exits with 1 before taking a snapshot, stopping containers, writing a run or applying retention

### Requirement: Labels belong to the app their service binds

The labels `holo.backup.skip` and `holo.backup.exclude` SHALL count for the supported app whose folder the service binds. If the service binds no app folder, holo SHALL fail the run before any snapshot or stop and name the service. If it binds an unsupported app folder and at most one supported app folder, holo SHALL ignore the labels. It SHALL warn if one supported app is affected. Disabled services SHALL use only file rules.

#### Scenario: Label on a service without data

- **GIVEN** the Compose service `proxy` has `holo.backup.skip: "true"` and binds no folder in `data_dir`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails and names `proxy`

### Requirement: Labels of a service that binds several apps

If a service binds more than one supported app folder, the labels `holo.backup.skip` and `holo.backup.exclude` SHALL count for the app of the same stack that has the name of the Compose service. Without such an app, holo SHALL ignore them with a warning that names the service.

#### Scenario: Service that reads the folder of another app

- **GIVEN** the Compose service `plex` has `holo.backup.exclude: "/transcode/"` and binds `plex/config` and `downloader/films` in `data_dir`
- **WHEN** the user runs `holo backup create`
- **THEN** holo leaves `/transcode/` out of the archive of `plex`, and the rules of `downloader` stay as they are

### Requirement: Reading the stacks

holo SHALL resolve each registered stack with `docker compose [-f compose.yml] -f .compose.auto.view.<pid>.<n>.yml --profile * config --format json`. The view file matches the auto file from `holo docker config`. On failure, holo SHALL retry without `--profile *`. It SHALL log the steps at debug level only. If the stack does not resolve, holo SHALL warn with the stack and error, use only `backup.toml` rules, and record that its labels were unread in the manifest.

#### Scenario: Stack that doesn't resolve

- **GIVEN** the stack `media` fails `docker compose config`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names `media`, still backs up its apps, and exits with 0 when they were written

### Requirement: Backups leave generated files alone

A backup and its dry run SHALL change none of a stack's generated files. holo SHALL remove the temporary `.compose.auto.view.<pid>.<n>.yml` file once Compose has read it.

#### Scenario: Generated files stay as they are

- **GIVEN** a registered stack whose `.compose.auto.yml` was written by an earlier `holo docker up`
- **WHEN** the user runs `holo backup create` or `holo backup create --dry-run`
- **THEN** that file keeps its bytes and modification time, and no `.compose.auto.view.<pid>.<n>.yml` remains

### Requirement: Helper container

holo SHALL archive and unpack app data in a container that runs holo's own binary as root: `docker run --rm -i --pull never --log-driver none --network none --read-only --user 0:0 --cap-drop ALL --security-opt no-new-privileges` with only the capabilities the step needs, from a local image that holo makes with `docker import` from an empty archive when it is missing.
holo SHALL use `--mount type=bind` with quoted source and target fields for every helper bind so Docker rejects a missing source.

#### Scenario: First run

- **GIVEN** no image `holo-helper:empty`
- **WHEN** the user runs `holo backup create`
- **THEN** holo runs `docker import` once to make it, and pulls no image

#### Scenario: App folder disappears after planning

- **GIVEN** a healthy run holds the app's data and `backup_keep_local` is 1
- **WHEN** the app folder disappears after planning and before the backup helper starts
- **THEN** the app fails, the folder remains absent, and holo keeps the earlier run

#### Scenario: Helper left by a killed run

- **GIVEN** a running container labelled `holo.helper=1`
- **WHEN** the user runs `holo backup create` or `holo restore`
- **THEN** holo kills it with a note before it starts

#### Scenario: Binary that can't run in the helper

- **GIVEN** a holo binary that needs shared libraries
- **WHEN** the helper container fails to start it
- **THEN** holo fails and says to use the static release binary

### Requirement: Helper labels

holo SHALL label each helper container `holo.managed=true` and `holo.helper=1`. holo SHALL make the helper image with `docker import --change "LABEL holo.managed=true"`, so the image carries `holo.managed=true`. An image that already exists SHALL keep its labels.

#### Scenario: Labels on the helper and its image

- **GIVEN** no image `holo-helper:empty`, and a registered app with data to back up
- **WHEN** the user runs `holo backup create`
- **THEN** holo makes the image with the label `holo.managed=true` and starts each helper container with the labels `holo.managed=true` and `holo.helper=1`

### Requirement: Helper command in the debug log

With `-v`, holo SHALL log each helper's full `docker run` command with stored environment values masked at debug level before it starts the helper.

#### Scenario: Helper command at debug level

- **GIVEN** the app `plex` has a data folder
- **WHEN** the user runs `holo -v backup create plex`
- **THEN** a debug line shows `docker run --rm -i` with both `--mount type=bind,"source=…",…` fields and `__helper archive`

#### Scenario: A resolved exclusion contains a stored value

- **GIVEN** a Compose label resolves to an exclusion containing a value from `holo env`
- **WHEN** the user runs `holo -v backup create`
- **THEN** the debug line masks that value and the archive still excludes the matching path

### Requirement: Archive contents

An app archive SHALL be a zstd-compressed tar readable by GNU tar. It SHALL start with the app folder and keep owners, modes, exact times, extended attributes, ACLs, hard links and sparse files. holo SHALL warn and skip each attribute with `=` or a line feed in its name. It SHALL skip sockets, warn for FIFOs and devices, and archive mounted folders empty with a warning. It SHALL warn for changed or missing entries, skip entries missing before their headers, and fail if the app root disappears.

#### Scenario: Readable without holo

- **WHEN** the user runs `zstd -d < apps/plex.tar.zst | tar -x -C /tmp/plex`
- **THEN** the files of `/opt/plex` appear in `/tmp/plex`

#### Scenario: Extended attribute value contains a line feed

- **GIVEN** an extended attribute whose value contains a line feed (`0x0A`)
- **WHEN** holo writes the app archive
- **THEN** it stores the value as lowercase hex in `HOLO.xattr.hex.<name>`
- **AND** GNU tar skips that attribute during extraction and warns about the unknown keyword

#### Scenario: Root-owned file

- **GIVEN** `/opt/ss/config.toml` is owned by root with mode 0600
- **WHEN** holo backs up `ss`
- **THEN** the archive holds the file with owner 0 and mode 0600

#### Scenario: App archive written

- **WHEN** holo finishes an app archive
- **THEN** it logs `✓ archived <app> (<size>)` with the size in the units of `holo backup ls`

### Requirement: Failed apps

When one app fails, holo SHALL delete its partial archive, go on with the others, record the app as failed with its error in the manifest, finish the run under its final name, and exit with 1, naming each failed app. When the disk of `backup_dir` is full, holo SHALL end the run at once, clean up, keep the folder `.partial`, and exit with 1. Workers aborted because another worker hit disk-full SHALL NOT be recorded as failed apps.

#### Scenario: One app fails

- **GIVEN** the archive of `plex` fails
- **WHEN** the user runs `holo backup create`
- **THEN** the other apps are written, the manifest marks `plex` as failed, and holo exits with 1

#### Scenario: Disk full in parallel archiving does not record aborted siblings as failed

- **GIVEN** parallel archiving is active and one worker encounters disk full (`ENOSPC`) while sibling workers are signalled to abort
- **WHEN** the run cleans up and exits
- **THEN** sibling workers aborted by the `ENOSPC` signal are not recorded as independent app failures, and the run reports disk full cleanly

### Requirement: One run at a time

`holo backup create` and `holo restore` SHALL take an exclusive lock on `backup.lock` next to the config file and fail at once when another command holds it.

#### Scenario: Second run

- **GIVEN** a backup is running
- **WHEN** the user runs `holo backup create` again
- **THEN** holo fails and reports that the backup lock is held

### Requirement: Dry run

With `--dry-run`, `holo backup create` SHALL print whether it would use a snapshot, a stop or neither, and why; each app with its folder, its exclude patterns and their sources, and the containers it would stop; the skipped apps; the warnings; and the free space of `backup_dir`. It SHALL print the mode line only when the plan has an app. It SHALL make no snapshot, stop no container, and write no run folder.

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

### Requirement: List runs

`holo backup ls` SHALL list readable runs in `backup_dir` on stdout, newest first. Each line SHALL give the name, age, state (`complete`, `failed: <n>` or `incomplete`), count (`1 app` or `<n> apps`), size and modes. The size SHALL sum the archives for a finished run and the files for a partial run. Sizes SHALL use binary units with one decimal, or bytes below 1 KiB. holo SHALL warn about unreadable runs and continue the list.

#### Scenario: Runs listed

- **GIVEN** a complete run and an interrupted one
- **WHEN** the user runs `holo backup ls`
- **THEN** stdout lists both, and marks the interrupted one `incomplete`

#### Scenario: Unreadable run omitted

- **GIVEN** a readable run and a finished run folder without a manifest
- **WHEN** the user runs `holo backup ls`
- **THEN** holo warns that the list leaves out the unreadable run, prints the readable run and its total, and exits with 0

### Requirement: Run list layout

Each run line of `holo backup ls`, with or without `--remote` or `--all`, SHALL start with the run name, one space, and the age of the run in parentheses: `just now` below one minute, else `<n>m ago`, `<n>h ago` or `<n>d ago` in the largest unit that fits. holo SHALL pad every column except the last to its widest cell, with two spaces between columns. The total line SHALL not be padded.

#### Scenario: Age of a run

- **GIVEN** the run `20261202T030000Z` in `backup_dir`, and the time is 2026-12-02 06:00 UTC
- **WHEN** the user runs `holo backup ls`
- **THEN** its line starts with `20261202T030000Z (3h ago)  `

### Requirement: Total of the runs

After the runs, `holo backup ls` SHALL print `total  <n> runs  <size>`, with `1 run` for one listed run, and the sum of the sizes on the lines above. It SHALL print no total line when the list is empty.

#### Scenario: Total of the runs

- **GIVEN** two runs of 1.0 GiB each in `backup_dir`
- **WHEN** the user runs `holo backup ls`
- **THEN** each line shows `1.0 GiB`, and the last line is `total  2 runs  2.0 GiB`

### Requirement: Verify a run

`holo backup verify [<run>]` SHALL check, for the given run or `latest`, each archive's SHA-256 against the manifest and read every archive to its end, checking member paths, types, and metadata required by restore. It SHALL exit with 0 when all pass, and fail naming each archive that doesn't.

#### Scenario: Damaged archive

- **GIVEN** `apps/plex.tar.zst` was changed after the run
- **WHEN** the user runs `holo backup verify`
- **THEN** holo fails and names `apps/plex.tar.zst`

### Requirement: Secrets stay out of output

holo SHALL never print the contents of an archived file, of `env.toml`, or of a container's environment. When reporting archive contents, holo SHALL name files, sizes and counts only. When showing exclusions, holo SHALL mask stored values. Invalid exclusion errors SHALL identify the source without revealing a stored value in the pattern or the underlying error.

#### Scenario: Stored token

- **GIVEN** `holo env` holds `CLOUDFLARE_API_TOKEN`
- **WHEN** the user runs `holo backup create` and `holo restore` at any verbosity
- **THEN** the token's value appears in no output

#### Scenario: Preview and validation of a resolved exclusion

- **GIVEN** a service uses a stored value in `holo.backup.exclude`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** the preview shows the exclusion with the value masked
- **AND** if the pattern is invalid, holo exits with 1 and names the source without showing the raw pattern

### Requirement: Folders without a service

holo SHALL print one note per run that lists, in byte order, the visible folders in `data_dir` that have no associated service, as not backed up. It SHALL leave `/opt/containerd`, the folder that containerd keeps by default, out of that note.

#### Scenario: Folders listed once

- **GIVEN** `data_dir` is `/opt` and holds the folders `containerd`, `old` and `spare`, and no service uses them
- **WHEN** the user runs `holo backup create`
- **THEN** holo prints one note that lists `old` and `spare` as not backed up, and doesn't name `containerd`

#### Scenario: Folder named containerd elsewhere

- **GIVEN** `data_dir` is `/srv/apps` and holds the folder `containerd`, which no service uses
- **WHEN** the user runs `holo backup create`
- **THEN** the note lists `containerd`

### Requirement: Snapshot removal output

holo SHALL show the output of the `btrfs` commands that remove a snapshot, except the line `WARNING: cannot read default subvolume id: Operation not permitted`. btrfs prints that line on every delete by a user, and holo SHALL show it only in debug output.

#### Scenario: Known btrfs warning

- **GIVEN** `btrfs subvolume delete` prints `WARNING: cannot read default subvolume id: Operation not permitted` and one other line
- **WHEN** holo removes its snapshot without `--verbose`
- **THEN** only the other line appears

### Requirement: Container names in output

Every line in which holo stops, starts, recovers or would stop a container SHALL name the container by its name, not its ID. The stop journal `backup-stopped` SHALL hold each container's ID and name. holo SHALL start containers by ID. When a journal holds no name for an ID, holo SHALL name that container by the first 12 characters of its ID.

#### Scenario: Stop by name

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo's stop and start lines name `plex`, not its ID

#### Scenario: Recovery by name

- **GIVEN** holo was killed after it stopped `plex`
- **WHEN** the user next runs `holo backup create`
- **THEN** holo starts `plex` by its ID and names `plex` in its output

#### Scenario: Journal without names

- **GIVEN** a `backup-stopped` journal that lists only container IDs
- **WHEN** the user next runs `holo backup create`
- **THEN** holo starts those containers and names each one by the first 12 characters of its ID

### Requirement: Containers kept running

For each container that a backup leaves running only because of `holo.backup.stop: "false"`, holo SHALL print a line that names the container and the label, in the backup and in its dry run.

#### Scenario: Label keeps a container running

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has the label `holo.backup.stop: "false"`
- **WHEN** the user runs `holo backup create plex --dry-run`, or the backup without a snapshot
- **THEN** holo prints that it keeps `tunnel` running because of `holo.backup.stop`

### Requirement: Free space in the dry run

The dry run SHALL give the free space of `backup_dir` in binary units with one decimal, such as `38.2 GiB`, and say when the run would create that folder.

#### Scenario: New backup folder

- **GIVEN** `backup_dir` doesn't exist yet
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space in binary units and says that the run will create `backup_dir`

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

### Requirement: Retention failures

When holo cannot delete a run, it SHALL warn with the run and the error, go on with the other runs, and exit with 1 at the end.

#### Scenario: Run that can't be deleted

- **GIVEN** an old run that holo has no permission to delete
- **WHEN** retention runs
- **THEN** holo warns and names the run, removes the other old runs, and exits with 1

### Requirement: Progress line

During a long step, holo SHALL show bytes done, ` of <total>` if known (`~<total>` for estimates), and speed over about ten seconds. With a known total and at least three seconds of speed samples, it SHALL show `about <time> left` when at least one second remains, rounding up to a whole second. Sizes SHALL use the units of `holo backup ls`. holo SHALL hide progress in a dry run or at the debug log level.

#### Scenario: Known total

- **GIVEN** an archive of 38.2 GiB, of which holo has handled 12.4 GiB at 480 MiB/s measured over at least three seconds
- **WHEN** the progress line updates
- **THEN** it reads `12.4 GiB of 38.2 GiB · 480.0 MiB/s · about 0:55 left`

#### Scenario: Estimate passed

- **GIVEN** an estimated total of 10.0 GiB
- **WHEN** the bytes done pass 10.0 GiB
- **THEN** the line shows the bytes done and the speed, without a total or a time left

#### Scenario: Parallel archives

- **GIVEN** holo starts archiving `plex`, then starts archiving `photos` while `plex` is still running
- **WHEN** both archives are still running
- **THEN** a terminal shows one line starting with `plex: `, and a journal shows a line per reporting interval for each archive, starting with `plex: ` and `photos: ` respectively
- **WHEN** `plex` finishes
- **THEN** the terminal switches to `photos`, and both outputs continue reporting `photos` without a label until it finishes

### Requirement: Progress on a terminal and in logs

On a terminal, holo SHALL update one line for the oldest running step at most five times a second and clear it when all steps end. Holo SHALL erase and redraw it around other log lines. Without a terminal, holo SHALL log a detail line for each step every 30 seconds, starting 30 seconds after that step starts. While steps overlap, each progress line SHALL start with the app or run name followed by `: `. When only one step remains, the terminal SHALL drop the label before it redraws that step.

#### Scenario: Scheduled run

- **GIVEN** a scheduled `holo backup create` whose log goes to the journal
- **WHEN** archiving an app takes two minutes
- **THEN** the journal holds about four progress detail lines under `→ archiving <app>`, and no control characters

#### Scenario: Warning during progress

- **GIVEN** a progress line on a terminal
- **WHEN** holo logs a warning during the step
- **THEN** the warning appears on its own line, and the progress line continues below it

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

### Requirement: Minimum free space

After the space check passes, if free space in `backup_dir` minus the estimate (or 0 without one) falls below `backup_min_free`, holo SHALL skip the backup before stopping containers. It SHALL warn with the free space and minimum, plus the estimate and space left when it has an estimate. It SHALL write no run, upload nothing, delete no run, and exit with 1. A result equal to the minimum SHALL proceed.

#### Scenario: Margin too small

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns `skipped the backup: backup_dir has 150.0 GiB free, the new run needs about 80.0 GiB, which would leave 70.0 GiB, less than backup_min_free 100.0 GiB. Free space, or lower backup_min_free`, stops no container, writes no run, and exits with 1

#### Scenario: First run

- **GIVEN** `backup_min_free` is `100G`, no earlier run, and `backup_dir` has 60.0 GiB free
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that there is no earlier run and warns `skipped the backup: backup_dir has 60.0 GiB free, less than backup_min_free 100.0 GiB. Free space, or lower backup_min_free`

#### Scenario: Enough margin

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 300.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** the backup runs

#### Scenario: Run that cannot fit

- **GIVEN** `backup_min_free` is set, and the estimate is larger than the free space
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with the error of the space check, not with a skip

### Requirement: Minimum free space in a dry run

`holo backup create --dry-run` SHALL print an estimated run size only when it has an estimate. It SHALL print space left after the run only when it has an estimate, `backup_min_free` is above 0 and the estimate fits. When the real run would skip, it SHALL warn `the run would be skipped` with the same sizes, list no containers to stop and no runs to upload or remove, and exit with 0 unless planning fails.

#### Scenario: Dry run that would skip

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints `70.0 GiB left after the run`, warns that the run would be skipped, lists no stop, upload or removal, and exits with 0

#### Scenario: Dry run without an estimate

- **GIVEN** `backup_min_free` is set, and there is no earlier run for this host
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space at `backup_dir` and notes that there is no earlier run to estimate the size

#### Scenario: Dry run with no minimum

- **GIVEN** `backup_min_free` is 0 and an estimate fits in the free space
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space and estimate, with no space left after the run

### Requirement: Show backup run details

`holo backup show [RUN]` SHALL read a finished run's manifest (name, path, or `latest`, default `latest`) without taking the backup lock, and print its metadata (including recorded run time independent of folder name), archive rows, errors, warnings, exclusions, and skipped paths on stdout. Stored `holo env` values SHALL be masked in `data_dir`, exclusion patterns and sources, skipped paths, and archive errors in plain-text and JSON output. It SHALL refuse `.partial` runs as incomplete.

#### Scenario: Inspect latest run

- **GIVEN** `backup_dir` contains a finished run with config and app archives
- **WHEN** the user runs `holo backup show`
- **THEN** stdout shows the run's metadata (time, state, host, holo version, `data_dir`, owner, stacks, total size) and each archive's target, status, mode, size, and file count

#### Scenario: Inspect run with failure and exclusions

- **GIVEN** a finished run has an archive with exclusion rules, skipped paths, or a recorded error
- **WHEN** the user runs `holo backup show <run>`
- **THEN** stdout includes the exclusion rules, skipped paths, and error details

#### Scenario: Plain-text show masks stored secrets in paths and sources

- **GIVEN** a stored `holo env` secret value appears in `data_dir`, an exclusion source, or a skipped path of a finished run
- **WHEN** the user runs `holo backup show <run>` without `--json`
- **THEN** the secret value is masked wherever it appears on stdout

#### Scenario: Incomplete run

- **GIVEN** `backup_dir` contains `20261201T030000Z.partial`
- **WHEN** the user runs `holo backup show 20261201T030000Z.partial`
- **THEN** holo fails with an error that the run is incomplete

### Requirement: Remove a local backup run

`holo backup rm <RUN>` SHALL remove only a local run folder (`YYYYMMDDTHHMMSSZ` or `YYYYMMDDTHHMMSSZ.partial`) from `backup_dir` while holding the backup lock, and SHALL never modify `backup_remote`. It SHALL refuse `latest`, paths outside `backup_dir`, symbolic links, non-directories, missing runs, and layouts where a protected folder lies inside a run folder.

#### Scenario: Remove a finished local run

- **GIVEN** `backup_dir` contains `20261201T030000Z`
- **WHEN** the user runs `holo backup rm 20261201T030000Z`
- **THEN** holo removes `backup_dir/20261201T030000Z` and logs that it removed the local run

#### Scenario: Remove a partial local run

- **GIVEN** `backup_dir` contains `20261201T030000Z.partial`
- **WHEN** the user runs `holo backup rm 20261201T030000Z.partial`
- **THEN** holo removes `backup_dir/20261201T030000Z.partial`

#### Scenario: Refuse latest or path traversal

- **WHEN** the user runs `holo backup rm latest` or `holo backup rm ../other`
- **THEN** holo fails without taking the lock or deleting anything

#### Scenario: Refuse a symbolic link

- **GIVEN** `backup_dir/20261201T030000Z` is a symbolic link to another directory
- **WHEN** the user runs `holo backup rm 20261201T030000Z`
- **THEN** holo fails without removing the link or its target

### Requirement: Unaligned sparse extents

When a sparse file reports a non-final non-empty data extent whose length is not a multiple of 512 bytes, holo SHALL fall back to archiving that file as a regular entry so GNU tar, `holo backup verify`, and `holo restore` can read the archive.

#### Scenario: Unaligned sparse extent falls back cleanly

- **GIVEN** a sparse file reports a non-final data extent whose length is not a multiple of 512 bytes
- **WHEN** holo writes the app archive
- **THEN** holo writes the file as a readable regular entry so `holo backup verify` and `holo restore` accept the archive

### Requirement: Crash-safe local run removal

Before deleting archive files from a local backup run folder during retention or `holo backup rm`, holo SHALL unlink `manifest.toml` and sync the run folder so an interrupted deletion cannot leave a damaged run counted as healthy.

#### Scenario: Partial deletion invalidates the run first

- **GIVEN** deletion of an old run fails after `manifest.toml` is removed while archive files remain undeletable
- **WHEN** retention runs again later
- **THEN** the half-deleted run is not counted as healthy and does not push out intact backups

#### Scenario: Interrupted rm leaves no valid manifest

- **GIVEN** `holo backup rm 20261201T030000Z` fails partway through deleting archive files
- **WHEN** the user runs `holo backup ls`
- **THEN** `20261201T030000Z` is no longer listed as a healthy run because `manifest.toml` was removed first

### Requirement: Backup signal handler restoration

After a backup or restore command exits its signal scope, holo SHALL restore default handling for every signal it registered.

#### Scenario: Default handlers restored after backup scope

- **GIVEN** `holo backup create` finishes or fails normally
- **WHEN** the process leaves the backup signal scope
- **THEN** signals registered for the backup return to their default handling

### Requirement: Exact container identifier matching

When matching container references (such as `network_mode: container:<id-or-name>`) during stop-per-app dependency planning, holo SHALL match exact full container IDs and exact container names across all containers before falling back to a unique hex ID prefix.

#### Scenario: Container named with hex characters matches exact name before hex ID prefix

- **GIVEN** one container has name `db` and another container has ID `db9911223344`
- **WHEN** a dependent container uses `network_mode: container:db`
- **THEN** holo resolves the provider to the container named `db` rather than failing as ambiguous

### Requirement: Live extended attribute races

When an extended attribute of a live file grows between its size check and read, holo SHALL retry with a larger buffer up to a bounded number of attempts. When an extended attribute vanishes before its value is read, holo SHALL skip it with a warning rather than failing the archive.

#### Scenario: Vanished extended attribute during archive

- **GIVEN** an extended attribute listed on a file disappears before its value is read
- **WHEN** holo archives the app
- **THEN** holo warns and skips that extended attribute while completing the app archive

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
