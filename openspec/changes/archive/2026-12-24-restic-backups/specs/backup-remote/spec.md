## ADDED Requirements

### Requirement: Remote repository and chunker alignment

holo SHALL keep a host's remote Restic v2 repository at `rclone:<backup_remote>/<host>/repo`. When initializing a missing remote repository while `<backup_dir>/repo` exists, holo SHALL run `restic init --from-repo <backup_dir>/repo --copy-chunker-params` (supplying independent password files for both repos) so `restic copy` deduplicates across both. Without a local repository (`backup_keep_local = 0`), holo SHALL run `restic init --repository-version 2`.

#### Scenario: Remote repository initialized from local chunker parameters

- **GIVEN** `backup_keep_local` is `1`, `<backup_dir>/repo` exists, and `holo_backup:nuc/repo` does not exist yet
- **WHEN** `holo backup create` runs
- **THEN** holo initializes `rclone:holo_backup:nuc/repo` with `--from-repo <backup_dir>/repo --copy-chunker-params` before copying snapshots

#### Scenario: Direct-to-remote initializes remote repository

- **GIVEN** `backup_keep_local` is `0` and `r2:holo-backups/nuc/repo` does not exist yet
- **WHEN** `holo backup create` runs
- **THEN** holo initializes `rclone:r2:holo-backups/nuc/repo` with `restic init --repository-version 2`

### Requirement: Remote retention requires at least one non-zero count

Whenever remote retention runs with `backup_remote` set, holo SHALL require that at least one of `backup_keep_remote`, `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly` is at least `1`. If all four are `0`, holo SHALL fail before backing up or forgetting any snapshot, naming those keys.

#### Scenario: All remote retention keys set to zero

- **GIVEN** `backup_remote` is set, `backup_keep_remote` is `0`, and `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly` are unset or `0`
- **WHEN** the user runs `holo backup create` or `holo backup upload`
- **THEN** holo fails before writing or forgetting anything, naming the remote retention keys

### Requirement: Host-side rclone bridge for helper containers

When `holo-helper` accesses a remote repository (direct-to-remote backup or remote restore), holo SHALL keep the container on `--network none` with no `rclone` config mounted inside it. holo SHALL run `rclone serve restic --stdio <remote_repo>` on the host and bridge it over a mode-`0700` Unix domain socket directory using `__helper restic-bridge <socket> bridge`.

#### Scenario: Direct-to-remote backup keeps credentials out of helper container

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is `r2:holo-backups`
- **WHEN** `holo backup create` backs up `plex`
- **THEN** the helper container runs with `--network none`, mounts no `rclone.conf`, and streams chunks through the host-side `rclone serve restic --stdio` bridge

### Requirement: Restic remote snapshots and copy

holo SHALL inspect remote runs via `restic snapshots --no-lock --json` against `rclone:<backup_remote>/<host>/repo`. A run counts as uploaded only when its promoted `kind:config` snapshot AND every completed `kind:app` snapshot exist remotely (matched by canonical ID `original.unwrap_or(id)` plus host, run, kind, app, stack, and state tags). When `backup_keep_local >= 1`, holo SHALL copy missing app IDs first, verify remotely, and copy promoted `kind:config` last.

#### Scenario: Uninitialized remote repository on ls

- **GIVEN** `backup_remote` is set and no Restic repository exists at `<backup_remote>/<host>/repo`
- **WHEN** the user runs `holo backup ls --remote`
- **THEN** stdout is empty and holo exits with 0

#### Scenario: Run copied to remote atomically with distinct destination IDs

- **GIVEN** `backup_keep_local` is `1` and `backup_remote` is set
- **WHEN** `holo backup create` writes a run, promotes `kind:config` via `restic tag` (setting `original` to the pending ID), and copies it via `restic copy`
- **THEN** holo copies missing app snapshot IDs first and promoted `kind:config` last, matches both repos via `original.unwrap_or(id)` + tags, confirms upload, and logs `✓ uploaded <run>`

#### Scenario: Config-only run never invokes unrestricted restic copy

- **GIVEN** a run has zero app snapshots and only a `kind:config` snapshot
- **WHEN** holo uploads that run to `backup_remote`
- **THEN** holo copies only the exact `kind:config` snapshot ID without invoking `restic copy` with an empty snapshot list

#### Scenario: Interrupted copy without kind:config counts as incomplete

- **GIVEN** the remote repository holds `kind:app` snapshots for `20261223T030000Z` without `kind:config`
- **WHEN** holo lists the remote repository
- **THEN** `20261223T030000Z` counts as `incomplete` and not uploaded

#### Scenario: Remote unreachable preserves local runs

- **GIVEN** `backup_keep_local` is `1` and `restic snapshots` against the remote fails due to a network error
- **WHEN** `holo backup create` finishes the local run
- **THEN** the local run stays in `<backup_dir>/repo`, holo forgets nothing locally or remotely, warns, and exits with 1

#### Scenario: Conflicting promoted config snapshots refuse upload and expiry

- **GIVEN** the remote repository holds a distinct promoted `kind:config` snapshot (different canonical ID) for the same host and timestamp as a local run, or a repository holds multiple promoted `kind:config` snapshots for the same run
- **WHEN** `holo backup upload` or `holo backup create` runs
- **THEN** holo refuses to overwrite or automatically delete the conflicting snapshots, keeps both copies intact, and exits non-zero

### Requirement: Upload missing local runs

After `backup create` (`backup_keep_local >= 1`) and on `backup upload`, holo SHALL copy oldest-first each finished local run of this host in the remote window missing remotely, continuing past failures and exiting 1 if any failed. With none pending, `backup upload` SHALL note `· every run is on the remote` (or no local runs of this host) and apply retention. Runs of other hosts SHALL never upload.

#### Scenario: Catch up after a failed remote copy

- **GIVEN** `backup_keep_local` is `1` and copying `20261222T030000Z` failed earlier
- **WHEN** `holo backup create` writes `20261223T030000Z` and the remote is reachable
- **THEN** holo copies `20261222T030000Z`, then `20261223T030000Z`, applies remote and local retention, and exits with 0

#### Scenario: Upload by hand with nothing pending

- **WHEN** the user runs `holo backup upload` and every local run in the window is already on the remote
- **THEN** holo notes `· every run is on the remote`, applies retention, and exits with 0

#### Scenario: Upload by hand under zero local retention

- **GIVEN** `backup_keep_local` is `0` and no local repository exists
- **WHEN** the user runs `holo backup upload`
- **THEN** holo notes that no local runs await upload, applies remote retention, and exits with 0

### Requirement: Interrupting remote Restic operations

On caught SIGINT, SIGTERM, or SIGHUP (preserving inherited ignores), holo SHALL signal only `restic` first, keep any `rclone` bridge alive up to 15s for lock release, stop the bridge, flag deferred prune (without pruning during interrupt exit), skip copies/retention, and exit 130. A second signal (except repeated SIGHUP) SHALL SIGKILL helpers, `restic`, and `rclone` groups and exit 130.

#### Scenario: Signal during restic copy

- **WHEN** the user presses Ctrl-C during `holo backup upload`
- **THEN** holo signals `restic`, waits for clean lock release, skips retention, and exits with 130

#### Scenario: Signal during direct-to-remote backup keeps bridge alive for unlock

- **GIVEN** `backup_keep_local` is `0` and a helper is backing up to the remote through the Unix-socket bridge
- **WHEN** the user presses Ctrl-C once
- **THEN** holo sends SIGINT to the helper's `restic`, keeps `rclone serve restic --stdio` alive until `restic` deletes its lock and exits, and leaves no stale lock

#### Scenario: Second signal during a stuck transfer

- **GIVEN** `holo backup upload` received a first SIGINT and `restic` has not exited yet
- **WHEN** a second SIGINT arrives
- **THEN** holo sends SIGKILL to all active `restic` and `rclone` process groups and exits at once with 130

## MODIFIED Requirements

### Requirement: Remote folder of a host

holo SHALL keep a host's Restic repository at `<backup_remote>/<host>/repo`, where `<host>` is the host name recorded in `manifest.toml`. holo SHALL add `/` between `backup_remote` and `<host>` unless `backup_remote` ends with `:` or `/`. When the host name is empty, `.`, `..`, or holds `/`, holo SHALL fail and say to set `hostname`.

#### Scenario: Remote at its root

- **GIVEN** `backup_remote` is `holo_backup:` and the host name is `nuc`
- **WHEN** holo accesses the remote repository
- **THEN** it targets `holo_backup:nuc/repo`

#### Scenario: Remote with a path

- **GIVEN** `backup_remote` is `r2:holo-backups` and the host name is `nuc`
- **WHEN** holo accesses the remote repository
- **THEN** it targets `r2:holo-backups/nuc/repo`

### Requirement: Remote window

The kept healthy set SHALL be the union of newest `backup_keep_remote` runs plus newest healthy runs across `backup_keep_daily` days, `backup_keep_weekly` ISO weeks, and `backup_keep_monthly` months (in `timezone`, failing closed if unreadable, else UTC). Failed/incomplete runs stay only while newer than the oldest `backup_keep_remote` healthy run (or newest healthy when `0`), capped at the newest `2` (also capped at `2` when zero healthy runs exist). Expired runs are the exact complement.

#### Scenario: Failed runs do not push out healthy ones

- **GIVEN** `backup_keep_remote` is `2`, healthy runs `20261201T030000Z` and `20261202T030000Z`, and newer failed runs `20261203T030000Z` and `20261204T030000Z`
- **WHEN** holo works out the window
- **THEN** all four runs stay in the window because only two are healthy

#### Scenario: GFS retention keeps daily, weekly, and monthly milestones

- **GIVEN** `backup_keep_remote` is `0`, `backup_keep_daily` is `7`, `backup_keep_weekly` is `4`, `backup_keep_monthly` is `2`, and daily healthy runs exist for 60 days
- **WHEN** holo evaluates remote retention
- **THEN** holo keeps the 7 latest daily runs, the newest run from each of the 4 latest ISO weeks, and the newest run from each of the 2 latest months, and marks every other healthy run expired

#### Scenario: Repeated failed runs remain bounded

- **GIVEN** `backup_keep_remote` is `1`, one healthy run exists, and four newer runs each fail on one app
- **WHEN** remote retention runs
- **THEN** holo keeps the healthy run and at most the two newest failed runs, forgetting and pruning the older failed runs

#### Scenario: Unreadable configured timezone refuses expiry

- **GIVEN** `timezone` is set to a zone whose tzdata cannot be loaded on the host
- **WHEN** remote retention evaluates daily, weekly, or monthly buckets
- **THEN** holo fails without forgetting any snapshot rather than falling back to UTC

### Requirement: rclone is needed

Commands accessing a remote Restic repo SHALL require `rclone` on `PATH`, failing with install/unset guidance if missing. When `backup_remote` is unset, local `backup create` SHALL run no `rclone`, and remote commands (`backup upload`, `--remote` flags on `ls`/`show`/`verify`/`prune`/`rm`/`restore`) SHALL fail saying to set `backup_remote`.

#### Scenario: rclone missing

- **GIVEN** `backup_remote` is set and no `rclone` is on `PATH`
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and says to install rclone or unset `backup_remote`

#### Scenario: No remote set

- **WHEN** the user runs `holo backup create` without `backup_remote`
- **THEN** holo writes the run into `<backup_dir>/repo`, applies local retention, and runs no `rclone` command

### Requirement: rclone settings that skip files

holo SHALL remove from child `restic` and `rclone` environments every `RCLONE_*` variable that selects, redirects, logs, or skips files (including `RCLONE_MAX_SIZE`, `RCLONE_EXCLUDE`, `RCLONE_HASH_FILTER`, `RCLONE_COMPARE_DEST`, `RCLONE_LOG_FILE`, `RCLONE_SYSLOG`, `RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`, `RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, and `RCLONE_NO_CHECK_DEST`) and conflicting `RESTIC_*` variables, keeping backend settings.

#### Scenario: Size filter set

- **GIVEN** `RCLONE_MAX_SIZE=50M` and a backup with a 64 MiB packfile
- **WHEN** holo backs up or copies to the remote
- **THEN** the packfile reaches the remote without being skipped

#### Scenario: Disruptive rclone logging or backup-dir variables set

- **GIVEN** `RCLONE_LOG_FILE=/tmp/rclone.log`, `RCLONE_IGNORE_ERRORS=true`, or `RCLONE_BACKUP_DIR=remote:trash` is set in the environment
- **WHEN** holo invokes `restic` or `rclone`
- **THEN** holo strips those variables while keeping backend configuration variables

### Requirement: Google Drive chunk size

holo SHALL run remote Restic/rclone writes with `RCLONE_DRIVE_CHUNK_SIZE=128M` unless that variable is already set in holo's environment or a `drive` remote in `rclone config redacted` sets `chunk_size`. In those cases, or when `rclone config redacted` fails, holo SHALL leave the variable as it is. Other backends ignore it.

#### Scenario: No chunk size set

- **GIVEN** a Google Drive remote without `chunk_size` in `rclone.conf`
- **WHEN** holo writes to the remote
- **THEN** `rclone` gets `RCLONE_DRIVE_CHUNK_SIZE=128M`

#### Scenario: Chunk size in rclone.conf

- **GIVEN** a Google Drive remote with `chunk_size = 32M` in `rclone.conf`
- **WHEN** holo writes to the remote
- **THEN** holo does not set `RCLONE_DRIVE_CHUNK_SIZE`, so rclone uses 32 MiB

#### Scenario: Chunk size in the environment

- **GIVEN** `RCLONE_DRIVE_CHUNK_SIZE=64M` in holo's environment
- **WHEN** holo writes to the remote
- **THEN** `rclone` gets `64M`

### Requirement: Upload output

holo SHALL log `→ uploading <run>` before copying a run with `restic copy` and `✓ uploaded <run>` when it finishes. By default, holo SHALL omit verbose subprocess noise; with `-v` it SHALL show sanitized diagnostic lines from `restic` and `rclone` as details.

#### Scenario: Upload lines

- **WHEN** holo copies run `20261223T030000Z` to the remote repository
- **THEN** stderr shows `→ uploading 20261223T030000Z` and then `✓ uploaded 20261223T030000Z`

### Requirement: rclone failure message

When a remote `restic` or `rclone` operation fails, holo SHALL report the sanitized primary error message (never exposing `RESTIC_PASSWORD` or `rclone.conf` secrets) and point to `-v` when additional diagnostic lines were suppressed.

#### Scenario: A failed rclone command

- **GIVEN** `rclone serve restic` fails with an authentication or quota error
- **WHEN** a remote operation fails
- **THEN** the warning includes the sanitized error message and hints at `-v` when more diagnostics exist

#### Scenario: A failed upload at the debug log level

- **GIVEN** holo runs with `-v` and a remote transfer emits multiple diagnostic lines
- **WHEN** the operation fails
- **THEN** holo shows the sanitized diagnostic lines as details without a `-v` hint

#### Scenario: Two archives differ

- **GIVEN** `restic check` reports multiple integrity errors on the remote
- **WHEN** verification fails
- **THEN** holo reports the first error and points to `-v` when more errors exist

### Requirement: Remote expiry

After uploads (or direct-to-remote backup when `backup_keep_local` is `0`), holo SHALL recompute the remote window from confirmed remote runs of this host only, unpublish expired runs first by forgetting their `kind:config` snapshots, then forget all remaining expired app and incomplete snapshots with `restic forget --prune --max-unused 5%`, logging `· removed run <name> from the remote` for each. Snapshots of other hosts SHALL stay untouched.

#### Scenario: Manifest verification failure skips expiry

- **GIVEN** a remote or local run's `/manifest.toml` cannot be read transiently during sync or expiry
- **WHEN** expiry runs
- **THEN** holo skips both remote and local expiry without forgetting any snapshot and exits non-zero

#### Scenario: Old remote runs removed

- **GIVEN** `backup_keep_remote` is `14` and 15 healthy uploaded runs of this host
- **WHEN** a 16th healthy run finishes on the remote
- **THEN** holo unpublishes and forgets the two oldest runs of this host, runs `restic prune --max-unused 5%`, and leaves other hosts untouched

#### Scenario: Newer upload failed

- **GIVEN** `backup_keep_remote` is `1`, one healthy uploaded run, and a newer healthy local run whose `restic copy` fails
- **WHEN** remote expiry runs
- **THEN** holo keeps the uploaded run

#### Scenario: Leftover upload

- **GIVEN** an expired incomplete run on the remote (app snapshots without `kind:config`) older than the oldest kept recent healthy run
- **WHEN** remote expiry runs
- **THEN** holo forgets those incomplete snapshots and prunes them

### Requirement: List remote runs

`holo backup ls --remote [--host <host>] [--json]` SHALL list runs of the requested host in `rclone:<backup_remote>/<host>/repo` with `--no-lock` on stdout, newest first, with run name and age, state (`complete`, `failed: <n>`, or `incomplete`), app count, logical size, and modes, followed by the total line (including repository raw size when available).

#### Scenario: Remote runs listed

- **GIVEN** two complete runs and one incomplete run on the remote
- **WHEN** the user runs `holo backup ls --remote`
- **THEN** stdout lists all three runs with their sizes, marks the incomplete run `incomplete`, and ends with the total line

### Requirement: Remote commands take the backup lock

`holo backup upload`, `holo backup prune`, `holo backup verify`, and `holo backup rm --remote` SHALL take the backup lock as `holo backup create` does and fail at once when another command holds it. `holo backup ls --remote`, `holo backup ls --all`, and `holo backup show --remote` SHALL use `--no-lock` and SHALL not take the local backup lock.

#### Scenario: Upload during a backup

- **GIVEN** `holo backup create` is running
- **WHEN** the user runs `holo backup upload`, `holo backup prune --remote`, or `holo backup verify --remote`
- **THEN** holo fails and reports that the backup lock is held

### Requirement: rclone credentials

holo SHALL pass `rclone` only repository paths and never print, mount into a helper container, or log `rclone`'s configuration. The only `rclone config` command holo runs SHALL be `rclone config redacted`, which hides secrets.

#### Scenario: Credentials stay in rclone

- **WHEN** holo runs a remote backup, copy, prune, or restore
- **THEN** no logged command line or helper container holds `rclone` credentials

### Requirement: Transfer progress

During `restic backup` and `restic restore` against a remote repository, holo SHALL parse Restic's `--json` status updates to drive the progress line with bytes done, total when known, speed, and time left. During `restic copy` and `restic prune`, holo SHALL show step lines (with `-v` detail lines) without synthetic byte ETAs.

#### Scenario: Long upload

- **GIVEN** a large direct-to-remote backup over a slow link
- **WHEN** holo backs up on a terminal
- **THEN** a progress line shows bytes handled, total, speed, and time left, and disappears before the completion line

### Requirement: List local and remote runs together

`holo backup ls --all [--json]` SHALL merge runs of this host from `<backup_dir>/repo` and `rclone:<backup_remote>/<host>/repo` (both read with `--no-lock`) newest first, showing each run once with its place (`local`, `local+remote`, `local+remote(incomplete)`, or `remote`), state, app count, logical size, and modes, followed by the total line.

#### Scenario: Runs in both places

- **GIVEN** run `20261203T030000Z` only in `<backup_dir>/repo`, `20261202T030000Z` in both repositories, and `20261201T030000Z` only in the remote repository
- **WHEN** the user runs `holo backup ls --all`
- **THEN** stdout lists all three once each marked `local`, `local+remote`, and `remote`, ending with the total line

### Requirement: Place of a run in the combined list

The place SHALL be `local` when the remote repository has no snapshots for the run, `local+remote` when the remote holds both the promoted `kind:config` and every completed `kind:app` snapshot (matched by canonical ID `original.unwrap_or(id)` + tags), and `local+remote(incomplete)` when the remote holds only a subset of the run's snapshots.

#### Scenario: Upload not finished

- **GIVEN** a complete local run whose remote copy has app snapshots without `kind:config` (or misses a completed app snapshot)
- **WHEN** the user runs `holo backup ls --all`
- **THEN** its line shows `local+remote(incomplete)` and `complete`

## REMOVED Requirements

### Requirement: Uploaded and healthy runs

**Reason**: Replaced by `Restic remote snapshots and copy`.
**Migration**: None required.

### Requirement: Remote listing

**Reason**: Replaced by `Restic remote snapshots and copy` using `restic snapshots --no-lock --json`.
**Migration**: None required.

### Requirement: Upload a run

**Reason**: Replaced by `Restic remote snapshots and copy` using `restic copy`.
**Migration**: None required.

### Requirement: Upload what is missing

**Reason**: Replaced by `Upload missing local runs`.
**Migration**: None required.

### Requirement: Interrupted remote commands

**Reason**: Replaced by `Interrupting remote Restic operations`.
**Migration**: None required.

### Requirement: Checks before an upload

**Reason**: Restic verifies cryptographic chunk hashes natively during `restic backup` and `restic copy`.
**Migration**: Use `holo backup verify` to run `restic check`.

### Requirement: Archive check during an upload

**Reason**: Removed with tar+zstd archives; Restic verifies content hashes natively.
**Migration**: None required.

### Requirement: Archive check before a resumed upload

**Reason**: Replaced by Restic's deduplicating `restic copy`.
**Migration**: None required.

### Requirement: Removal of a stopped upload

**Reason**: Restic safely leaves unreferenced packs for `restic prune` and retention cleans expired incomplete runs.
**Migration**: None required.

### Requirement: Local retention after a failed archive check

**Reason**: Local tar SHA-256 pre-upload checks are removed with tar archives.
**Migration**: None required.

### Requirement: Manifest check after the upload

**Reason**: Replaced by copying `kind:config` last via `restic copy` after verifying app snapshots.
**Migration**: None required.

### Requirement: Download a run

**Reason**: Removed because `holo restore <run> [ADDRESS…] --remote [--host <host>]` restores directly from the remote repository.
**Migration**: Use `holo restore <run> [ADDRESS…] --remote` (and `--host <host>` for another host).

### Requirement: Private and checked downloads

**Reason**: Removed alongside `holo backup download`.
**Migration**: None required.

### Requirement: Finish an interrupted expiry

**Reason**: Replaced by two-phase unpublish-first `restic forget` and `restic prune`.
**Migration**: None required.

### Requirement: MD5 check of an upload

**Reason**: Restic verifies encrypted blob SHA-256 integrity natively inside the repository protocol.
**Migration**: None required.

### Requirement: Content check of an upload

**Reason**: Replaced by Restic's content-addressed storage and `holo backup verify`.
**Migration**: None required.

### Requirement: Distinct local finished and partial runs in combined listing

**Reason**: `.partial` folders no longer exist; incomplete runs are timestamps without a `kind:config` snapshot.
**Migration**: None required.

### Requirement: Failed upload checks with zero local retention

**Reason**: When `backup_keep_local` is `0`, holo streams directly to the remote repository without a local repository.
**Migration**: None required.
