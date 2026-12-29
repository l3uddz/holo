# backup Specification

## Purpose

Define how `holo backup` saves the host preferences and stacks and each app's folder in `data_dir` as one archive per app, consistent through a btrfs snapshot or a stop of the app's containers, fast through parallel reads and multithreaded compression, with excludes from files, labels and the command line, and how it lists and verifies finished runs.

## Requirements

### Requirement: Back up the host

`holo backup create [<address>…]` SHALL write one run (`YYYYMMDDTHHMMSSZ`) into `<backup_dir>/repo` when `backup_keep_local >= 1`, or directly into `rclone:<backup_remote>/<host>/repo` when `backup_keep_local` is `0`. Each selected app gets a tagged `kind:app` snapshot of `/apps/<app>` (with `--host <host>` and verified `--parent`), committed by a final `kind:config` snapshot. holo SHALL exit 0 only when all backups, copies, and retention succeed.

#### Scenario: Full run

- **GIVEN** registered stacks `infra` (`dockflare`) and `media` (`plex`) and folders `/opt/dockflare` and `/opt/plex`
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes `kind:app` snapshots for `dockflare` and `plex` and commits `kind:config` with `manifest.toml`, exiting with 0

#### Scenario: One app

- **WHEN** the user runs `holo backup create plex`
- **THEN** the run writes a `kind:app` snapshot for `plex` and a `kind:config` snapshot, and no other app snapshot

#### Scenario: Unknown address

- **WHEN** the user runs `holo backup create nope`
- **THEN** holo names the address and writes no snapshot

#### Scenario: Retention fails after a good run

- **GIVEN** no `backup_remote`, and `restic forget` or `restic prune` fails after the new run finishes
- **WHEN** `holo backup create` finishes all snapshots
- **THEN** holo warns with the retention error and exits with 1

#### Scenario: Interrupted run stays incomplete

- **WHEN** holo is killed after writing `dockflare` and before committing `kind:config`
- **THEN** `holo backup ls` lists that run as `incomplete` and `latest` skips it

### Requirement: Restic binary and password

Repository operations SHALL require `restic` (`>= 0.18.0`, resolving `mise` shims and verifying a static Linux binary before stopping containers) and non-empty `RESTIC_PASSWORD` in `holo env` or the environment. Missing/outdated `restic` or missing `RESTIC_PASSWORD` SHALL fail before stopping containers or writing data. holo SHALL never pass `RESTIC_PASSWORD` in CLI flags, container `-e` args, logs, or errors.

#### Scenario: Missing password

- **GIVEN** `RESTIC_PASSWORD` is unset in `env.toml` and in the environment
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails before taking a snapshot or stopping containers, and tells the user to set `RESTIC_PASSWORD` with `holo env set RESTIC_PASSWORD` and keep an offline copy

#### Scenario: Missing or outdated restic binary

- **GIVEN** `restic` is absent from `PATH` or reports version `0.17.3`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails and says that holo requires `restic` 0.18.0 or newer

#### Scenario: Dynamic restic binary rejected before stopping containers

- **GIVEN** the `restic` binary on `PATH` requires shared libraries
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails before stopping any container and says to install the static `restic` release binary

### Requirement: Repository layout and initialization

When `backup_keep_local >= 1`, `<backup_dir>/repo` (mode `0700`) SHALL hold the local Restic v2 repo, with cache and pack temp space outside `backup_dir` (`RESTIC_CACHE_DIR` or `$XDG_CACHE_HOME/holo/restic` and `restic-tmp`). Missing repos SHALL auto-init on `backup create` (copying chunker params from an existing remote repo if present). Non-empty non-repo dirs, wrong passwords (exit 12), and locked repos (exit 11) SHALL fail clearly. Duplicate run timestamps SHALL be rejected.

#### Scenario: First backup initializes the local repository

- **GIVEN** `backup_keep_local` is `1` and `<backup_dir>/repo` does not exist
- **WHEN** the user runs `holo backup create`
- **THEN** holo creates `<backup_dir>/repo` with mode `0700`, initializes a Restic v2 repository, and writes the run's snapshots

#### Scenario: Wrong repository password

- **GIVEN** `<backup_dir>/repo` was initialized with another password
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails reporting that `RESTIC_PASSWORD` does not unlock the repository, and changes nothing

#### Scenario: Legacy tar runs in backup_dir stay untouched

- **GIVEN** `backup_dir` still holds an older tar folder `20261201T030000Z`
- **WHEN** the user runs `holo backup create`
- **THEN** holo creates `<backup_dir>/repo`, ignores the legacy folder, and leaves it untouched

### Requirement: App names

An app name SHALL be one UTF-8 service folder name of at most 228 bytes, with no colon or control character. Service discovery excludes hidden folders and `lost+found`. In a run without addresses, holo SHALL warn and skip apps with unsupported names. If an address uses an unsupported name, holo SHALL report the reason and write no run.

#### Scenario: Unsupported service folder name

- **GIVEN** the registered stack `media` contains `my_app` and `bad:name`, each with a data folder
- **WHEN** the user runs `holo backup create`
- **THEN** holo archives the data of `my_app`, warns that it skips `bad:name`, and includes both service folders in the config archive

### Requirement: Manifest

`manifest.toml` inside `kind:config` SHALL record format `2`, holo version, run time, host, redacted `data_dir`, `stacks_dir`, `default_stacks_dir`, `uid`, `gid`, and stacks. Per target it SHALL record kind, name, stack, mode, `snapshot_id` and `canonical_id` (for completed apps), logical bytes, packed added bytes, file/warning counts, redacted rules/sources, raw skipped stack files (masked on `show`), status, and redacted error. holo SHALL reject unsupported formats and invalid names.

#### Scenario: Newer format

- **GIVEN** a `kind:config` snapshot whose `manifest.toml` has format version `3`
- **WHEN** the user runs `holo backup show` or `holo restore` on it
- **THEN** holo fails and says that a newer holo wrote the run

### Requirement: Backup folder checks

When `backup_keep_local >= 1`, holo SHALL create `backup_dir` (mode `0700`) when missing and SHALL refuse a `backup_dir` inside `data_dir`, a registered stack, or the config folder (compared as real paths), or a layout where those protected folders lie inside `<backup_dir>/repo`.

#### Scenario: Backup folder in the data folder

- **GIVEN** `data_dir` is `/opt`, `backup_dir` is `/opt/backups`, and `backup_keep_local` is `1`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails, names both preferences, and writes no snapshot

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

holo SHALL refuse if all selected app folders are missing and this host's active prior state (newest healthy run in `<backup_dir>/repo` when `backup_keep_local >= 1`, or `<config_dir>/backup-state.toml` when `backup_keep_local == 0`) recorded any of them. It SHALL refuse if the config file is missing and a healthy local run recorded a stack, recovering `backup-stopped` first on a real run. It SHALL stop before snapshots, stops, or retention. A dry run SHALL warn and exit 0.

#### Scenario: Data filesystem is unavailable

- **GIVEN** the newest healthy local run for this host recorded `plex`, and `data_dir` is missing or empty
- **WHEN** the user runs `holo backup create`
- **THEN** holo reports that no app has a data folder and names the earlier run, exits with 1, and preserves earlier runs

#### Scenario: Missing data in a dry run

- **GIVEN** the newest healthy local run for this host recorded `plex`, and no selected app has a data folder
- **WHEN** the user runs `holo backup create plex --dry-run`
- **THEN** holo warns `the run would fail` and names the earlier run, lists no stop, upload, or removal, and exits with 0 unless planning fails for an app

#### Scenario: First run or earlier run with only configuration

- **GIVEN** no selected app has a data folder, and this host has no earlier healthy run, or that run holds only configuration
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes a healthy run with only the `kind:config` snapshot

#### Scenario: One of two app folders is missing

- **GIVEN** the newest healthy local run recorded `plex` and `caddy`, and only `caddy` still has a data folder
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `plex` has no data folder and writes a healthy run with `caddy` and `kind:config`

#### Scenario: Config file is missing

- **GIVEN** the config file is missing, the newest healthy local run in `<backup_dir>/repo` recorded a registered stack, and there is no `backup-stopped` journal
- **WHEN** the user runs `holo backup create`
- **THEN** holo names the missing file and the earlier run, suggests `holo restore <time> --config`, exits with 1, and preserves earlier runs

#### Scenario: Missing config file after an interrupted run

- **GIVEN** the config file is missing, the newest healthy local run recorded a stack, and `backup-stopped` lists a stopped container
- **WHEN** the user runs `holo backup create`
- **THEN** holo starts the container and removes `backup-stopped` before reporting the missing config file and exiting with 1

#### Scenario: Missing config file and unreadable backup_dir after an interrupted run

- **GIVEN** the config file is missing, `backup_dir` is unreadable, and `backup-stopped` lists a stopped container
- **WHEN** the user runs `holo backup create`
- **THEN** holo starts the container and removes `backup-stopped`
- **AND** holo then reports the `backup_dir` error and exits with 1

#### Scenario: Missing config file that set backup_dir

- **GIVEN** the missing config file set `backup_dir` or `hostname`, and no healthy run of this host exists in the default `<backup_dir>/repo`
- **WHEN** the user runs `holo backup create`
- **THEN** holo finds no earlier run and writes a new run in the `backup_dir` that applies without the file

#### Scenario: Missing config file in a dry run

- **GIVEN** the config file is missing and the newest healthy local run recorded a registered stack
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo warns `the run would fail: <message>` with the same message as a real run and exits with 0

#### Scenario: Existing config file has no registered stacks

- **GIVEN** the config file exists with no registered stack, and the newest healthy local run recorded stacks
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes a healthy run with only `kind:config`

### Requirement: Config snapshot

Each run's `kind:config` snapshot SHALL be backed up with `restic backup .` from a mode-`0700` staging folder holding `manifest.toml`, `config/config.toml`, `config/env.toml` (when present), and stacks (excluding `.compose.auto*.yml`/`compose.auto*.yml`), tagged `state:pending`, and promoted ONLY after exit 0 via `restic tag --retry-lock 30s --json` confirming `changed_snapshots == 1`. Promoted beats leftover `state:pending`; unpromoted counts as incomplete.

#### Scenario: Unreadable stack file

- **GIVEN** a file in a stack folder that the user cannot read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file, leaves it out of `kind:config`, lists it in `manifest.toml`, and finishes the run

#### Scenario: Config snapshot committed

- **WHEN** holo finishes committing the `kind:config` snapshot
- **THEN** it logs `✓ backed up the config and stacks` with the added and total sizes

#### Scenario: Unreadable stack file with a name that is not UTF-8

- **GIVEN** an unreadable file in a stack folder whose name holds byte `0xE9`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and lists the file in `manifest.toml` with U+FFFD in place of that byte, and finishes the run

#### Scenario: Failed config snapshot is not published

- **GIVEN** `restic backup .` for `kind:config` exits with code 3 after writing a snapshot
- **WHEN** holo handles the exit code
- **THEN** holo forgets that config snapshot so the run remains unpublished and exits with 1

#### Scenario: Active repository lock fails pre-flight before stopping containers

- **GIVEN** the target repository still holds a non-stale lock after `restic unlock`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails before stopping any container or writing snapshots and reports the active lock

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

Without a snapshot, holo SHALL stop, back up, and restart one app at a time (noting that with `backup_keep_local = 0`, containers stay stopped while the app uploads directly to the remote). It SHALL stop running containers with writable binds in the app folder, except those with `holo.backup.stop: "false"`, and their namespace dependents, starting providers first. A selected `--rm` or paused container SHALL fail the app before any stop, also in a dry run.

#### Scenario: Stop and start

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo runs `docker stop` for `plex`, backs up `plex`, runs `docker start` for `plex`, and records mode `stopped`

#### Scenario: Stop and start under the step

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** holo backs up `plex`
- **THEN** it logs `→ backing up plex (stopped)`, then the `stopping` and `starting` detail lines under it, then `✓ backed up plex (...)`

#### Scenario: Shared network namespace

- **GIVEN** `vpn` binds `/opt/vpn` and `client` uses `network_mode: service:vpn`
- **WHEN** holo backs up `vpn` without a snapshot
- **THEN** holo stops `client`, then `vpn`, and after the backup starts `vpn`, then `client`

#### Scenario: Container that never stops

- **GIVEN** `tunnel` binds `/opt/plex/certs` and has `holo.backup.stop: "false"`
- **WHEN** holo backs up `plex` without a snapshot
- **THEN** holo doesn't stop `tunnel`

#### Scenario: Docker removes a selected container when it stops

- **GIVEN** `job` runs with `--rm` and has a writable bind in `plex`, and another app can be backed up
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `job`, fails `plex` at the `stop` stage without stopping any of its containers, backs up the other app, and exits with 1

#### Scenario: Paused container

- **GIVEN** paused container `worker` has a writable bind in `plex`, and another app can be backed up
- **WHEN** holo runs a stop-per-app backup
- **THEN** holo names `worker`, says Docker resumes a paused container to stop it, fails `plex` without stopping any of its containers, backs up the other app, and exits with 1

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

holo SHALL journal planned stops in `backup-stopped` beside config and restart them after failure or caught SIGINT/SIGTERM/SIGHUP (keeping inherited ignores), signalling `restic` gracefully first so locks release before stopping any bridge, reporting errors before exit 130. A second signal (except repeated SIGHUP) exits at once, keeping the journal with a rerun hint. Before planning backup or restore, holo SHALL recover `backup-stopped` IDs (skipping missing ones). Dry runs leave it alone.

#### Scenario: Ctrl-C during a stop

- **GIVEN** holo stopped `plex` to back it up
- **WHEN** the user presses Ctrl-C
- **THEN** holo signals `restic` cleanly, waits for lock release, starts `plex`, leaves the run unpublished (`incomplete`), and exits with 130

#### Scenario: Second signal escalates a stuck cleanup

- **GIVEN** a backup or restore received a first SIGINT while stopping or restarting containers and cleanup is still waiting
- **WHEN** a second SIGINT arrives
- **THEN** holo force-stops active helpers and bridges, keeps `backup-stopped`, prints a hint to rerun `holo backup create` or `holo restore`, and exits immediately with 130

#### Scenario: Inherited SIGHUP ignore is preserved

- **GIVEN** `holo backup create` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` arrives during the backup
- **THEN** holo ignores `SIGHUP` and completes the backup normally

#### Scenario: Killed during a stop

- **GIVEN** holo was killed after stopping `plex`, so `backup-stopped` lists `plex`
- **WHEN** the user next runs `holo backup create` or `holo restore`
- **THEN** holo first starts `plex` with a note

### Requirement: Exclusions

holo SHALL enforce `backup.toml`, `holo.backup.exclude`, and `--exclude` in a pre-walk via `/var/tmp/holo/excludes` (never CLI args). Excluded dirs/dir-mounts stay empty; file-mounts, FIFOs, and devices warn and skip; sockets skip silently. On `live`/`stopped` sources, holo SHALL fail closed on newline-containing excluded, mounted, or special paths before reading data, and strip raced entries via `restic ls` + `restic rewrite --forget`. Rules redact in `manifest.toml`.

#### Scenario: Patterns from three places

- **GIVEN** `media/plex/backup.toml` with `exclude = ["Cache/"]`, `holo.backup.exclude: "*.log"` on `plex`, and `--exclude Transcode/`
- **WHEN** the user runs `holo backup create plex --exclude Transcode/`
- **THEN** the `plex` snapshot holds `Cache/` and `Transcode/` as empty folders, excludes `*.log`, and keeps a regular file named `Cache` if one exists

#### Scenario: Pattern without a slash

- **GIVEN** the pattern `*.tmp`
- **WHEN** holo backs up an app with `a.tmp` and `x/y/b.tmp`
- **THEN** the snapshot holds neither file

#### Scenario: Dollar sign in an exclude label

- **GIVEN** the label `holo.backup.exclude: "/$$RECYCLE.BIN/"` on a service binding an app folder with `$RECYCLE.BIN/sample`
- **WHEN** the user runs `holo backup create`
- **THEN** the snapshot holds `$RECYCLE.BIN` as an empty folder without `sample`

#### Scenario: Device node in app data is skipped with a warning

- **GIVEN** an app folder contains a character device node `dev/null`
- **WHEN** holo backs up that app
- **THEN** holo warns, excludes `dev/null` from the snapshot, and completes the backup so restore succeeds without `CAP_MKNOD`

#### Scenario: Mutable backup enforces exclusions for files created after pre-walk

- **GIVEN** `holo backup create --live` (or stopped mode with a `holo.backup.stop: "false"` container) runs with exclude pattern `*.tmp`, `Cache`, `*` + `!/keep`, or `NewCache/`, and a running process creates a matching file after pre-walk and before Restic scans its folder
- **WHEN** the backup finishes
- **THEN** the committed snapshot excludes the newly created matching entry while keeping excluded directories empty and leaking no paths into process arguments

#### Scenario: Mutable backup fails closed on newline-containing excluded or mounted path

- **GIVEN** a live or stopped backup encounters an excluded entry, special file, or mount point whose path contains a literal newline
- **WHEN** holo runs the pre-walk
- **THEN** holo fails that app before Restic reads data, telling the user to use a btrfs snapshot or rename the entry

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

holo SHALL run app backups and restores in `holo-helper:empty` using static `holo` and `restic` with `--rm -i --pull never --log-driver none --network none --read-only --cap-drop ALL --security-opt no-new-privileges`. Backups SHALL mount source at `/apps/<app>`, use disk `TMPDIR`, send password/excludes on stdin, drop UID/GID and groups with ambient `CAP_DAC_READ_SEARCH`, and pass `--host`, `--parent`/`--force`, `--with-atime`, `--pack-size 64`, and `device-id-for-hardlinks=true`.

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

- **GIVEN** a `holo` or `restic` binary that needs shared libraries
- **WHEN** holo checks helper binaries before starting
- **THEN** holo fails and says to use the static release binary

#### Scenario: Stable path across btrfs snapshots

- **GIVEN** two consecutive snapshot-mode backups of `plex` from different `.holo-snapshot-<time>` directories
- **WHEN** holo backs up `plex` on the second run
- **THEN** both snapshots record `/apps/plex` with the host name, holo passes the prior `plex` snapshot as `--parent`, and unchanged files are skipped without re-reading

#### Scenario: Repository files stay owned by the host user

- **GIVEN** `/opt/db/secret.key` is owned by root with mode `0600` and `backup_keep_local` is `1`
- **WHEN** the user runs `holo backup create db`
- **THEN** `db` is backed up successfully and every file created in `<backup_dir>/repo`, cache, and pack temp belongs to the host user

### Requirement: Helper labels

holo SHALL label each helper container `holo.managed=true` and `holo.helper=1`. holo SHALL make the helper image with `docker import --change "LABEL holo.managed=true"`, so the image carries `holo.managed=true`. An image that already exists SHALL keep its labels.

#### Scenario: Labels on the helper and its image

- **GIVEN** no image `holo-helper:empty`, and a registered app with data to back up
- **WHEN** the user runs `holo backup create`
- **THEN** holo makes the image with the label `holo.managed=true` and starts each helper container with the labels `holo.managed=true` and `holo.helper=1`

### Requirement: Helper command in the debug log

With `-v`, holo SHALL log each helper's `docker run` command with stored environment values masked at debug level before starting it. Neither `RESTIC_PASSWORD` nor exclude patterns SHALL appear on the `docker run` command line.

#### Scenario: Helper command at debug level

- **GIVEN** the app `plex` has a data folder
- **WHEN** the user runs `holo -v backup create plex`
- **THEN** a debug line shows `docker run --rm -i` with `--mount type=bind` and `__helper restic-backup`

#### Scenario: A resolved exclusion contains a stored value

- **GIVEN** a Compose label resolves to an exclusion containing a value from `holo env`
- **WHEN** the user runs `holo -v backup create`
- **THEN** the debug line contains no stored value and the backup still excludes the matching path

### Requirement: Failed apps

When an app exits non-zero—including exit code `3` unless every Restic error record is a vanished file/dir strictly below `/apps/<app>` (which counts as complete with warnings)—holo SHALL mark the app failed, forget any partial snapshot for it, continue with other apps, commit `kind:config` as failed, flag deferred prune, and exit 1. On local `backup_dir` disk full (`ENOSPC`), holo SHALL stop without committing `kind:config` and exit 1.

#### Scenario: One app fails

- **GIVEN** backing up `plex` fails while `caddy` succeeds
- **WHEN** the user runs `holo backup create`
- **THEN** `caddy` is backed up, `manifest.toml` marks `plex` as failed, and holo exits with 1

#### Scenario: Disk full in parallel archiving does not record aborted siblings as failed

- **GIVEN** a local backup encounters disk full (`ENOSPC`) on `backup_dir`
- **WHEN** the run cleans up and exits
- **THEN** holo stops without committing `kind:config` and reports disk full cleanly

#### Scenario: Unreadable file exit code 3 fails the app and preserves healthy runs

- **GIVEN** `backup_keep_local` is `1` with an earlier healthy run, and `plex/db.sqlite` returns `EIO` or `EACCES` so `restic backup` exits 3
- **WHEN** holo processes the result
- **THEN** holo marks `plex` as failed, forgets its incomplete snapshot, marks the run failed so the earlier healthy run is preserved, and exits with 1

#### Scenario: Vanished live file exit code 3 completes with warnings

- **GIVEN** a temporary file strictly below `/apps/plex` disappears during a live read so `restic backup` exits 3 reporting only `no such file or directory`
- **WHEN** holo processes the result
- **THEN** `plex` is recorded as complete with warnings and holo logs the sanitized warning details

### Requirement: One run at a time

`holo backup create` and `holo restore` SHALL take an exclusive lock on `backup.lock` next to the config file and fail at once when another command holds it.

#### Scenario: Second run

- **GIVEN** a backup is running
- **WHEN** the user runs `holo backup create` again
- **THEN** holo fails and reports that the backup lock is held

### Requirement: Dry run

With `--dry-run`, `holo backup create` SHALL print the target repository, mode and reason, each app with folder, masked exclusions, and containers to stop, skipped apps, warnings, free space when `backup_keep_local >= 1`, and planned local removals without calling `rclone`. It SHALL make no snapshot, stop no container, and write no repository data. It SHALL take `backup.lock` and fail when another command holds it.

#### Scenario: Plan only

- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the plan, runs no `docker stop` and no `btrfs` command, and writes no repository data

#### Scenario: Retention in the plan

- **GIVEN** `backup_keep_local` is `2`, no `backup_remote`, and three healthy runs in `<backup_dir>/repo`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo lists the two oldest runs that a healthy run would forget, and modifies nothing

#### Scenario: Remote in the plan

- **GIVEN** `backup_remote` is set
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes the remote repository `<backup_remote>/<host>/repo` and runs no `rclone` command

#### Scenario: Direct-to-remote dry run

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is `holo_backup:`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes that snapshots stream directly to `holo_backup:<host>/repo`, skips local `backup_dir` free space checks, and exits with 0

### Requirement: List runs

`holo backup ls [--json]` SHALL list runs of this host in the active repository (`<backup_dir>/repo` when `backup_keep_local >= 1`, or `rclone:<backup_remote>/<host>/repo` when `backup_keep_local` is `0`) using `--no-lock`, newest first, with name, age, state (`complete`, `failed: <n>`, or `incomplete`), app count, logical size, and modes. Runs of other hosts SHALL be omitted. If the repository does not exist, holo SHALL print nothing and exit 0.

#### Scenario: Runs listed

- **GIVEN** the active repository holds a complete run and an interrupted run lacking `kind:config`
- **WHEN** the user runs `holo backup ls`
- **THEN** stdout lists both runs newest first and marks the interrupted one `incomplete`

#### Scenario: Unreadable run omitted

- **GIVEN** the active repository holds a readable run and a `kind:config` snapshot with invalid summary metadata
- **WHEN** the user runs `holo backup ls`
- **THEN** holo warns that the list leaves out the unreadable run, prints the readable run and total, and exits with 0

### Requirement: Run list layout

Each run line of `holo backup ls`, with or without `--remote` or `--all`, SHALL start with the run name. For a valid UTC date and time on or after the Unix epoch, holo SHALL append one space and the age in parentheses. The age is `just now` below one minute, else `<n>m ago`, `<n>h ago` or `<n>d ago` in the largest unit that fits. Otherwise holo SHALL omit the age. holo SHALL pad every column except the last to its widest cell, with two spaces between columns. The total line SHALL not be padded.

#### Scenario: Age of a run

- **GIVEN** the run `20261202T030000Z` in `backup_dir`, and the time is 2026-12-02 06:00 UTC
- **WHEN** the user runs `holo backup ls`
- **THEN** its line starts with `20261202T030000Z (3h ago)  `

#### Scenario: An impossible run date

- **GIVEN** a snapshot tagged `run:20260230T030000Z` in an incomplete run
- **WHEN** the user runs `holo backup ls`
- **THEN** the list shows `20260230T030000Z` and the state `incomplete` without an age

### Requirement: Total of the runs

After the runs, `holo backup ls` SHALL print `total  <n> runs  <size>` (with `1 run` for one listed run, plus stored repository size when available). It SHALL print no total line when the list is empty.

#### Scenario: Total of the runs

- **GIVEN** the active repository holds two runs of 1.0 GiB logical size each
- **WHEN** the user runs `holo backup ls`
- **THEN** each line shows `1.0 GiB` and the last line prints `total  2 runs` with the total size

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

### Requirement: Prune unreferenced repository data

`holo backup prune [--remote] [--max-unused <spec>] [--dry-run]` SHALL take `backup.lock` and run `restic prune` against the active repo (defaulting `--max-unused` to `5%`). Before writes, holo SHALL read `was_pending` then persist `prune_pending = true` in `backup-state.toml`. Maintenance SHALL prune if `was_pending`, forgets, failures, or rewrites occurred (not `restic tag` promotion), clearing on prune or clean `!was_pending` finish; never prune during exit 130.

#### Scenario: Manual prune on the remote

- **GIVEN** `backup_remote` is set
- **WHEN** the user runs `holo backup prune --remote --max-unused 0`
- **THEN** holo runs `restic prune --max-unused 0` against the remote repository and reports freed, remaining, and non-zero repacked sizes (or `nothing to free, <remaining> stored` when nothing is freed or repacked)

#### Scenario: Prune dry run

- **GIVEN** an existing backup repository
- **WHEN** the user runs `holo backup prune --dry-run`
- **THEN** holo runs `restic prune --dry-run` without setting `prune_pending` and reports the freed, remaining, and non-zero repack sizes (or `nothing to free, <remaining> stored`) as a dry run rather than a completed prune

#### Scenario: Automatic prune after forgetting expired runs

- **GIVEN** retention forgets snapshots of 2 expired runs
- **WHEN** forgetting finishes
- **THEN** holo runs `restic prune --max-unused 5%` on that repository

#### Scenario: No prune when a healthy run forgets nothing

- **GIVEN** a healthy run finishes with no pending deferred prune and retention finds no expired runs
- **WHEN** retention finishes
- **THEN** holo skips `restic prune`

#### Scenario: Interrupted run defers prune to next locked backup

- **GIVEN** a backup was interrupted by Ctrl-C or `SIGKILL` mid-write
- **WHEN** the user next runs `holo backup create` or `holo backup upload`
- **THEN** holo runs `restic prune --max-unused 5%` during maintenance without delaying the earlier interrupt exit 130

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

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has `holo.backup.stop: "false"`
- **WHEN** the user runs `holo backup create plex --dry-run`, or the backup without a snapshot
- **THEN** holo prints that it keeps `tunnel` running because of `holo.backup.stop`

### Requirement: Free space in the dry run

When `backup_keep_local >= 1`, the dry run SHALL give the free space of `backup_dir` in binary units with one decimal, such as `38.2 GiB`, and say when the run would create that folder. When `backup_keep_local` is `0`, the dry run SHALL omit `backup_dir` free space because no local repository is written.

#### Scenario: New backup folder

- **GIVEN** `backup_keep_local` is `1` and `backup_dir` doesn't exist yet
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space in binary units and says that the run will create `backup_dir`

### Requirement: Local retention

When `backup_keep_local >= 1`, after `backup create` or `backup upload`, holo SHALL apply keep-last only (`backup_keep_local`, ignoring remote GFS keys) to healthy runs of this host in `<backup_dir>/repo`, plus at most the newest `2` failed/incomplete runs newer than the oldest kept healthy run (or newest `2` when zero healthy runs exist). Expired runs SHALL unpublish `kind:config` first, then forget app snapshots and prune `--max-unused 5%`, never touching other hosts or non-repo files.

#### Scenario: Old runs removed

- **GIVEN** `backup_keep_local` is `2`, no `backup_remote`, and healthy runs `20261201T030000Z`, `20261202T030000Z`, and `20261203T030000Z` in `<backup_dir>/repo`
- **WHEN** `holo backup create` writes healthy run `20261204T030000Z`
- **THEN** holo unpublishes and forgets `20261201T030000Z` and `20261202T030000Z`, prunes `<backup_dir>/repo`, logs `· removed run <name>` for each, and keeps the two newest runs

#### Scenario: Failed runs do not count

- **GIVEN** `backup_keep_local` is `2` and runs `20261201T030000Z` (healthy) and `20261202T030000Z` (failed: 1)
- **WHEN** `holo backup create` writes failed run `20261203T030000Z`
- **THEN** holo forgets nothing because only one run is healthy

#### Scenario: Old interrupted run

- **GIVEN** `backup_keep_local` is `1`, an incomplete run `20261201T030000Z` (no `kind:config`), and healthy run `20261202T030000Z`
- **WHEN** `holo backup create` writes healthy run `20261203T030000Z`
- **THEN** holo forgets both `20261201T030000Z` and `20261202T030000Z` and prunes the repository

#### Scenario: Other folders stay

- **GIVEN** `backup_dir` holds a folder `keep-me` and a file `notes.txt` alongside `repo`
- **WHEN** retention runs
- **THEN** holo leaves both in place

### Requirement: Local retention in the dry run

A dry run SHALL list the local runs in `<backup_dir>/repo` that a healthy new run would forget without calling `rclone` or modifying repositories. With `backup_keep_local` `0`, it SHALL note that snapshots stream directly to `<backup_remote>/<host>/repo` with no local repository.

#### Scenario: Preview local removals with a remote set

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` is set, and `<backup_dir>/repo` holds one older healthy run of this host
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo names the older run as a local removal if the remote copy succeeds, runs no `rclone` command, and changes nothing

#### Scenario: Preview zero local retention with a remote set

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is set
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo notes that snapshots stream directly to `<backup_remote>/<host>/repo` with no local repository, runs no `rclone` command, and changes nothing

#### Scenario: Retention after a planning failure

- **GIVEN** `backup_keep_local` is `1`, one healthy local run, and an app whose data folder is a link
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo lists no local removal and exits with 1

### Requirement: Runs that are not on the remote stay

When `backup_keep_local >= 1` and `backup_remote` is set, local retention SHALL forget a finished run of this host only if it is confirmed uploaded on the remote (matched by canonical ID `original.unwrap_or(id)` + tags) or outside the remote window. If listing the remote fails, holo SHALL forget no local run. Uncopied finished runs in the remote window SHALL produce one warning telling the user to run `holo backup upload`.

#### Scenario: Upload failed

- **GIVEN** `backup_keep_local` is `2`, `backup_remote` is set, and copying `20261201T030000Z` failed
- **WHEN** a later `holo backup create` cannot copy it either
- **THEN** holo keeps `20261201T030000Z` in `<backup_dir>/repo`, warns with the pending count, and says to run `holo backup upload`

#### Scenario: Old interrupted run with a remote

- **GIVEN** `backup_keep_local` is `1`, `backup_remote` is set, an incomplete run `20261201T030000Z`, and healthy run `20261202T030000Z`
- **WHEN** `holo backup create` writes and copies a newer healthy run
- **THEN** holo forgets the incomplete run locally without warning about pending upload

#### Scenario: Run of an old host name

- **GIVEN** `hostname` changed from `old` to `new` and `<backup_dir>/repo` holds runs of `old`
- **WHEN** local retention runs
- **THEN** holo leaves runs of `old` untouched

#### Scenario: Two catch-ups in a row

- **GIVEN** `backup_keep_local` is `1`, `backup_keep_remote` is `2`, and three healthy local runs not yet copied
- **WHEN** `holo backup create` runs twice with a working remote
- **THEN** holo copies only runs in the remote window, never duplicates runs, and keeps one local and two remote runs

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
- **WHEN** backing up an app takes two minutes
- **THEN** the journal holds about four progress detail lines under `→ backing up <app>`, and no control characters

#### Scenario: Warning during progress

- **GIVEN** a progress line on a terminal
- **WHEN** holo logs a warning during the step
- **THEN** the warning appears on its own line, and the progress line continues below it

### Requirement: Backup progress

While `restic backup` runs for an app, the progress line SHALL read Restic's `--json` status updates and show bytes done and speed, adding the total scanned bytes and estimated time left only once Restic finishes scanning (`seconds_remaining > 0` appears). When an app finishes, holo SHALL log `✓ backed up <app> (added <packed_added>, <total> total)` in binary units.

#### Scenario: Total hidden while scanning

- **GIVEN** `restic backup --json` emits status updates whose `total_bytes` is still growing and `seconds_remaining` is absent or `0`
- **WHEN** the progress line updates
- **THEN** holo shows bytes done and speed without a total or time left until `seconds_remaining > 0` appears, and keeps the total if `seconds_remaining` drops out intermittently later

#### Scenario: Incremental app backup output

- **GIVEN** `plex` has 40.0 GiB of data of which 120.0 MiB packed was added since the previous run
- **WHEN** holo finishes backing up `plex`
- **THEN** stderr logs `✓ backed up plex (added 120.0 MiB, 40.0 GiB total)`

### Requirement: Local minimum free space

When `backup_keep_local >= 1` and `backup_min_free > 0`, holo SHALL skip `holo backup create` before stopping containers or writing snapshots if `backup_dir` currently has less than `backup_min_free` free space, warning with both sizes and exiting 1. In a dry run, holo SHALL warn `the run would be skipped` and exit 0. When `backup_keep_local` is `0`, holo SHALL skip this local space check.

#### Scenario: Local disk below minimum free space

- **GIVEN** `backup_keep_local` is `1`, `backup_min_free` is `50G`, and `backup_dir` has `30.0 GiB` free
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns that `backup_dir` has `30.0 GiB` free, less than `backup_min_free` `50.0 GiB`, stops no container, writes no snapshot, and exits with 1

#### Scenario: Direct-to-remote skips local backup_dir space check

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, `backup_min_free` is `50G`, and `backup_dir` has `1.0 GiB` free
- **WHEN** the user runs `holo backup create`
- **THEN** holo streams directly to the remote without skipping for `backup_min_free`

#### Scenario: Dry run would skip on low local space

- **GIVEN** `backup_keep_local` is `1`, `backup_min_free` is `50G`, and `backup_dir` has `30.0 GiB` free
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo warns `the run would be skipped` naming `30.0 GiB` and `50.0 GiB`, lists no stops or removals, and exits with 0

### Requirement: Show backup run details

`holo backup show [RUN] [--remote] [--host <host>] [--json]` SHALL read `manifest.toml` from `kind:config` (default `latest`) with `--no-lock` and without taking `backup.lock` in the active repo (remote for `--remote`, `--host` or `backup_keep_local = 0`). It SHALL refuse incomplete runs and print metadata, target rows, errors, warnings, exclusions and skipped paths on stdout with stored secrets redacted. Plain text SHALL use the run list's age rules.

#### Scenario: Inspect latest run

- **GIVEN** the active repository holds a finished run with config and app snapshots
- **WHEN** the user runs `holo backup show`
- **THEN** stdout shows run metadata and each target's status, mode, snapshot ID, added size, logical size, and file count

#### Scenario: Inspect run with failure and exclusions

- **GIVEN** a finished run has exclusions, skipped paths, or a failed app
- **WHEN** the user runs `holo backup show <run>`
- **THEN** stdout includes the exclusion rules, skipped paths, and error details

#### Scenario: Plain-text show masks stored secrets in paths and sources

- **GIVEN** a stored `holo env` secret value appeared in `data_dir`, an exclusion source, or a skipped path at backup time (even if rotated later or viewed on another host)
- **WHEN** the user runs `holo backup show <run>` without `--json`
- **THEN** the secret value stays redacted wherever it appears on stdout

#### Scenario: Incomplete run

- **GIVEN** a run timestamp has app snapshots without a `kind:config` snapshot
- **WHEN** the user runs `holo backup show <run>`
- **THEN** holo fails with an error that the run is incomplete

#### Scenario: Inspect remote run directly

- **GIVEN** `backup_remote` holds finished run `20261223T030000Z`
- **WHEN** the user runs `holo backup show 20261223T030000Z --remote`
- **THEN** stdout prints its details directly from the remote `kind:config` snapshot

### Requirement: Remove a backup run

`holo backup rm <RUN> [--remote]` SHALL take the backup lock, refuse `latest` and non-timestamp names, unpublish `<RUN>` first by forgetting its `kind:config` snapshot, then forget all remaining `kind:app` snapshots of `<RUN>` belonging to this host from the active repository (remote when `--remote` is given or `backup_keep_local` is `0`), and run `restic prune --max-unused 5%`. Without `--remote` under `backup_keep_local >= 1`, it SHALL never touch `backup_remote`.

#### Scenario: Remove a local run from the repository

- **GIVEN** `backup_keep_local` is `1` and `<backup_dir>/repo` holds snapshots for run `20261223T030000Z`
- **WHEN** the user runs `holo backup rm 20261223T030000Z`
- **THEN** holo forgets `kind:config` first, then the app snapshots, prunes `<backup_dir>/repo`, and logs a single completion message naming the run and repository

#### Scenario: Remove a remote run explicitly

- **GIVEN** `backup_remote` holds snapshots for run `20261223T030000Z`
- **WHEN** the user runs `holo backup rm 20261223T030000Z --remote`
- **THEN** holo unpublishes and forgets `20261223T030000Z` on the remote, prunes it, and leaves `<backup_dir>/repo` untouched

#### Scenario: Refuse latest or invalid run name

- **WHEN** the user runs `holo backup rm latest` or `holo backup rm ../other`
- **THEN** holo fails without taking the lock or modifying any repository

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

### Requirement: Zero local retention requires a backup remote

When `backup_keep_local` is `0` and `backup_remote` is unset, `holo backup create` (with or without `--dry-run`) SHALL fail before stopping containers, writing any run, or deleting any local run, naming `backup_remote` and `backup_keep_local`.

#### Scenario: Zero local retention without backup_remote is refused

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is unset
- **WHEN** the user runs `holo backup create` or `holo backup create --dry-run`
- **THEN** holo fails before stopping any container, writing any run, or deleting any local run, and the error names `backup_remote` and `backup_keep_local`

### Requirement: Direct-to-remote backups under zero local retention

When `backup_keep_local` is `0` and `backup_remote` is set, the remote repository `rclone:<backup_remote>/<host>/repo` SHALL be the active repository for `create`, `ls`, `show`, `verify`, `prune`, `rm`, and `restore`. `holo backup create` SHALL stream snapshots directly to the remote without creating `<backup_dir>/repo`. If a leftover `<backup_dir>/repo` exists from earlier use, holo SHALL warn without treating it as active.

#### Scenario: Direct-to-remote run creates no local repository

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is `holo_backup:`, and `backup_dir` does not exist
- **WHEN** the user runs `holo backup create`
- **THEN** holo backs up directly to `rclone:holo_backup:<host>/repo`, applies remote retention, and leaves `backup_dir` uncreated

#### Scenario: Leftover local repo does not shadow remote latest

- **GIVEN** `backup_keep_local` was switched from `1` to `0`, `<backup_dir>/repo` holds an older run, and `backup_remote` holds a newer run
- **WHEN** the user runs `holo backup ls` or `holo restore latest`
- **THEN** holo warns about the leftover `<backup_dir>/repo` and uses the remote repository

### Requirement: Last healthy run state cache

When `backup_keep_local` is `0`, holo SHALL save non-secret per-host run metadata (timestamp, stack presence, and app names) in `<config_dir>/backup-state.toml` (mode `0600`, atomic symlink-safe write, refusing paths that collide with `config.toml`) after each healthy run. Under `backup_keep_local = 0`, missing-data checks SHALL read `backup-state.toml` (ignoring corrupt or symlinked files with a warning) without calling `rclone`.

#### Scenario: Missing data directory detected under zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_remote` is set, `<config_dir>/backup-state.toml` records that a previous healthy run backed up `plex`, and `data_dir` is empty
- **WHEN** the user runs `holo backup create`
- **THEN** holo reports that no app has a data folder and names the earlier run, stops no container, writes no snapshot, and exits with 1

#### Scenario: Config file named backup-state.toml is refused

- **GIVEN** `HOLO_CONFIG` points at a file named `backup-state.toml` and `backup_keep_local` is `0`
- **WHEN** the user runs `holo backup create` or `holo backup upload`
- **THEN** holo fails naming `backup-state.toml` without overwriting the config file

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
