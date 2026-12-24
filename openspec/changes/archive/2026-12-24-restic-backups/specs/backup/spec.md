## ADDED Requirements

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

### Requirement: Verify repository

`holo backup verify [--remote] [--host <host>] [--read-data | --read-data-subset <spec>]` SHALL take the backup lock and run `restic check` against the active repository (remote when `--remote` or `--host` is given, or when `backup_keep_local` is `0`; local `<backup_dir>/repo` when `backup_keep_local >= 1`). It SHALL forward `--read-data` or `--read-data-subset`, exit 0 on pass, and fail with Restic's error otherwise.

#### Scenario: Verify local repository structure

- **WHEN** `backup_keep_local` is `1` and the user runs `holo backup verify`
- **THEN** holo takes the backup lock, runs `restic check` against `<backup_dir>/repo`, and exits with 0 when it passes

#### Scenario: Sampled data verification on remote

- **GIVEN** `backup_remote` is set
- **WHEN** the user runs `holo backup verify --remote --read-data-subset 5%`
- **THEN** holo takes the backup lock and runs `restic check --read-data-subset 5%` against `rclone:<backup_remote>/<host>/repo`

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
- **THEN** holo runs `restic prune --max-unused 0` against the remote repository and reports the outcome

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

### Requirement: Remove a backup run

`holo backup rm <RUN> [--remote]` SHALL take the backup lock, refuse `latest` and non-timestamp names, unpublish `<RUN>` first by forgetting its `kind:config` snapshot, then forget all remaining `kind:app` snapshots of `<RUN>` belonging to this host from the active repository (remote when `--remote` is given or `backup_keep_local` is `0`), and run `restic prune --max-unused 5%`. Without `--remote` under `backup_keep_local >= 1`, it SHALL never touch `backup_remote`.

#### Scenario: Remove a local run from the repository

- **GIVEN** `backup_keep_local` is `1` and `<backup_dir>/repo` holds snapshots for run `20261223T030000Z`
- **WHEN** the user runs `holo backup rm 20261223T030000Z`
- **THEN** holo forgets `kind:config` first, then the app snapshots, prunes `<backup_dir>/repo`, and logs the removal

#### Scenario: Remove a remote run explicitly

- **GIVEN** `backup_remote` holds snapshots for run `20261223T030000Z`
- **WHEN** the user runs `holo backup rm 20261223T030000Z --remote`
- **THEN** holo unpublishes and forgets `20261223T030000Z` on the remote, prunes it, and leaves `<backup_dir>/repo` untouched

#### Scenario: Refuse latest or invalid run name

- **WHEN** the user runs `holo backup rm latest` or `holo backup rm ../other`
- **THEN** holo fails without taking the lock or modifying any repository

### Requirement: Backup progress

While `restic backup` runs for an app, the progress line SHALL read Restic's `--json` status updates and show bytes done, total scanned bytes when known, speed, and estimated time left. When an app finishes, holo SHALL log `✓ backed up <app> (added <packed_added>, <total> total)` in binary units.

#### Scenario: Incremental app backup output

- **GIVEN** `plex` has 40.0 GiB of data of which 120.0 MiB packed was added since the previous run
- **WHEN** holo finishes backing up `plex`
- **THEN** stderr logs `✓ backed up plex (added 120.0 MiB, 40.0 GiB total)`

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

## MODIFIED Requirements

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

holo SHALL enforce `backup.toml`, `holo.backup.exclude`, and `--exclude` via `rules::matcher` in a pre-walk across all modes, writing escaped patterns only to `/var/tmp/holo/excludes` (never CLI args). Excluded dirs/dir-mounts stay empty; file-mounts, FIFOs, and devices warn and skip; sockets skip silently. For mutable sources (`live` and `stopped`), holo SHALL strip raced entries via `restic ls` + `restic rewrite --forget`. Rules redact in `manifest.toml`.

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

### Requirement: Dry run

With `--dry-run`, `holo backup create` SHALL print the target repository, mode and reason, each app with folder, masked exclusions, and containers to stop, skipped apps, warnings, free space when `backup_keep_local >= 1`, and planned local removals without calling `rclone`. It SHALL make no snapshot, stop no container, and write no repository data or lock files.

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

### Requirement: Free space in the dry run

When `backup_keep_local >= 1`, the dry run SHALL give the free space of `backup_dir` in binary units with one decimal, such as `38.2 GiB`, and say when the run would create that folder. When `backup_keep_local` is `0`, the dry run SHALL omit `backup_dir` free space because no local repository is written.

#### Scenario: New backup folder

- **GIVEN** `backup_keep_local` is `1` and `backup_dir` doesn't exist yet
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space in binary units and says that the run will create `backup_dir`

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

### Requirement: Total of the runs

After the runs, `holo backup ls` SHALL print `total  <n> runs  <size>` (with `1 run` for one listed run, plus stored repository size when available). It SHALL print no total line when the list is empty.

#### Scenario: Total of the runs

- **GIVEN** the active repository holds two runs of 1.0 GiB logical size each
- **WHEN** the user runs `holo backup ls`
- **THEN** each line shows `1.0 GiB` and the last line prints `total  2 runs` with the total size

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

### Requirement: Show backup run details

`holo backup show [RUN] [--remote] [--host <host>] [--json]` SHALL read `manifest.toml` from `kind:config` (default `latest`) with `--no-lock` and without taking `backup.lock`, targeting the active repo (remote when `--remote`/`--host` is given or `backup_keep_local` is `0`). It SHALL print metadata, target rows, errors, warnings, exclusions, and skipped paths on stdout with stored secrets redacted, refusing incomplete runs.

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

## REMOVED Requirements

### Requirement: Run folder

**Reason**: Replaced by Restic repositories (`<backup_dir>/repo` and `rclone:<backup_remote>/<host>/repo`) where `kind:config` commits runs atomically.
**Migration**: Legacy tar folders remain untouched in `backup_dir` until removed manually.

### Requirement: Protected folders inside run folders

**Reason**: Timestamped run folders under `backup_dir` are replaced by `<backup_dir>/repo`, protected by `Backup folder checks`.
**Migration**: Keep `data_dir`, stacks, and the config folder outside `backup_dir`.

### Requirement: Config archive

**Reason**: Replaced by `Config snapshot` (`kind:config` in Restic).
**Migration**: None required.

### Requirement: Archive contents

**Reason**: Tar+zstd archive format is replaced by Restic snapshots (`Helper container`).
**Migration**: Legacy `.tar.zst` files remain readable with `zstd -d | tar -x`.

### Requirement: Verify a run

**Reason**: Replaced by `Verify repository` (`holo backup verify` runs `restic check` under `backup.lock`).
**Migration**: Run `holo backup verify [--remote] [--read-data | --read-data-subset <spec>]`.

### Requirement: Space check before a backup

**Reason**: Incremental Restic backups do not duplicate the full size of the previous run; local space safety is handled by `Local minimum free space`.
**Migration**: Set `backup_min_free` to the minimum free space to keep in `backup_dir` when `backup_keep_local >= 1`.

### Requirement: Archive progress

**Reason**: Replaced by `Backup progress` driven by Restic `--json` status updates.
**Migration**: None required.

### Requirement: Minimum free space

**Reason**: Replaced by `Local minimum free space` (drops full-run archive subtraction and skips local check under `backup_keep_local = 0`).
**Migration**: None required.

### Requirement: Minimum free space in a dry run

**Reason**: Folded into `Local minimum free space`.
**Migration**: None required.

### Requirement: Remove a local backup run

**Reason**: Replaced by `Remove a backup run` (`holo backup rm <RUN> [--remote]` unpublishes, forgets, and prunes).
**Migration**: Pass a run timestamp (`YYYYMMDDTHHMMSSZ`), with optional `--remote`.

### Requirement: Unaligned sparse extents

**Reason**: Custom GNU tar sparse encoding is removed; Restic handles sparse files natively.
**Migration**: None required.

### Requirement: Crash-safe local run removal

**Reason**: Replaced by two-phase unpublish-first `restic forget` and `restic prune`.
**Migration**: None required.

### Requirement: Live extended attribute races

**Reason**: Custom tar xattr reader is removed; Restic scans xattrs natively.
**Migration**: None required.

### Requirement: Zero local retention

**Reason**: Replaced by `Direct-to-remote backups under zero local retention`.
**Migration**: None required.

### Requirement: Cached last healthy run estimate

**Reason**: Replaced by `Last healthy run state cache` (`<config_dir>/backup-state.toml`).
**Migration**: Old `backup-last-run.toml` files are ignored and may be removed.
