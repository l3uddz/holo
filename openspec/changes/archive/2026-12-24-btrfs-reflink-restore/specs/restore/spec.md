# Spec Delta

## ADDED Requirements

### Requirement: Seed btrfs app restore staging with reflinks

On btrfs, when restoring an app with an existing real live directory on the same mount as `data_dir`, holo SHALL confirm `/apps/<name>` is a directory in the snapshot, reflink-clone into `<wrap>/apps/<name>` only non-empty regular files in both trees, and run `restic restore --overwrite always` without `--sparse`. It SHALL skip symlinks, non-regular files, cross-mount paths, verified `holo.btrfs.nocow` dirs, `+C` live files, and per-file live errors.

#### Scenario: Unchanged live files share btrfs extents even with ample free space

- **GIVEN** `data_dir` is on btrfs with ample free space and `/opt/plex` holds unchanged non-inline files matching the snapshot
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo seeds those regular files into `<wrap>/apps/plex` with reflinks before calling `restic restore --overwrite always` (without `--sparse`), restored unchanged files share btrfs extents with `/opt/.plex.replaced-<time>`, and `plex` runs again

#### Scenario: Snapshot missing the app root directory is still rejected

- **GIVEN** a snapshot in the run keeps its tags and canonical ID but no longer contains `/apps/plex`
- **WHEN** the user runs `holo restore latest plex --discard-old` on btrfs while `/opt/plex` exists
- **THEN** holo fails before stopping any container or creating `<wrap>/apps/plex`, leaves `/opt/plex` untouched, and does not discard live data

#### Scenario: Corrupted or unreadable seeded live file is repaired accurately

- **GIVEN** `/opt/plex/media.bin` on btrfs has different bytes than the snapshot with the same size and modification time, and `/opt/plex/zero-lead.bin` fails Restic verification while its snapshot copy begins with zero bytes
- **WHEN** the user runs `holo restore latest plex`
- **THEN** `restic restore --overwrite always` (without `--sparse`) restores the exact snapshot bytes for both files

#### Scenario: Snapshot type transitions and live special files succeed on seeded staging

- **GIVEN** `/opt/plex` on btrfs has a regular file at `sub` where the snapshot holds a directory, a non-empty directory at `link` where the snapshot holds a symlink, and a Unix socket at `sock` where the snapshot holds a regular file
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo skips seeding `sub`, `link`, and `sock`, restores all three snapshot entries without error, and completes the restore

#### Scenario: Live nodatacow directories and files are never reflinked

- **GIVEN** `media/plex` declares `holo.btrfs.nocow: /config/db`, `/opt/plex/config/db/app.sqlite` has `+C`, and `/opt/plex/extra.db` also carries `+C`
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** holo skips seeding files inside `config/db` and skips `extra.db`, restores `config/db/app.sqlite` freshly with inherited `+C`, and does not share extents with live `+C` files

#### Scenario: Damaged live inode error falls back to restoring from backup

- **GIVEN** opening, inspecting, or cloning one live file in `/opt/plex` fails with a live-side error such as `EIO` or `EUCLEAN`
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** holo removes any incomplete staged file for that path, skips seeding that file, and lets `restic restore` restore it cleanly from the snapshot

#### Scenario: Hardlinks, metadata, ACLs, and xattrs survive seeding

- **GIVEN** the snapshot records a hardlink pair, non-default file permissions, exact timestamps, a POSIX ACL, and an extended attribute on unchanged files present in `/opt/plex`
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** the restored hardlink pair shares one inode with link count 2 and every seeded file keeps its recorded permissions, timestamps, ACL, and extended attributes

#### Scenario: Excluded live files absent from the snapshot are not kept

- **GIVEN** `/opt/plex/cache/temp.bin` exists on disk but was excluded from the snapshot
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** holo does not seed `cache/temp.bin` and the restored `/opt/plex/cache/temp.bin` does not exist

#### Scenario: Non-btrfs or missing live folder skips seeding

- **GIVEN** `data_dir` is on ext4, or `/opt/plex` does not exist on btrfs
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores into an empty staging folder with `--sparse` and without seeding or `--overwrite always`

#### Scenario: Fatal destination clone error aborts cleanly before stopping containers

- **GIVEN** seeding a live file on btrfs fails with a destination or resource error such as `ENOSPC`, `EDQUOT`, or `EROFS`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails before stopping any container, removes `<data_dir>/.plex.restore-<time>`, and leaves `/opt/plex` untouched

### Requirement: Deferred low-space check for single-app btrfs restores

For an apps-only restore of one app onto btrfs with a live folder whose full snapshot exceeds free space, holo SHALL run `restic restore --dry-run --overwrite always --json` against the seeded stage, re-measure free space and capacity, and require `estimated_bytes + min(1 GiB, capacity / 100) <= free` (using Restic's reported logical restore size) before restoring or stopping containers. On failure or signal, holo SHALL remove the stage and leave live data and containers untouched.

#### Scenario: Single-app btrfs restore succeeds when changed files plus reserve fit

- **GIVEN** `data_dir` is on btrfs, `/opt/plex` exists, the `plex` snapshot is larger than `data_dir` free space, and the logical size of changed or missing files plus `min(1 GiB, capacity / 100)` fits in free space after seeding (locally or via `--remote`)
- **WHEN** the user runs `holo restore latest plex` (or `holo restore latest --apps` when `plex` is the only app)
- **THEN** holo seeds unchanged files, verifies space with `restic restore --dry-run --overwrite always --json`, restores the changed files, swaps `/opt/plex` atomically, and succeeds

#### Scenario: All-unchanged restore treats omitted total_bytes as zero

- **GIVEN** a deferred single-app btrfs restore where every seeded file matches the snapshot and Restic's dry-run JSON summary omits `total_bytes`
- **WHEN** holo evaluates the dry-run summary
- **THEN** holo treats the estimated restore size as `0 B`, checks only the safety reserve against free space, and completes the restore

#### Scenario: Deferred low-space check refuses when estimate plus reserve exceeds free space

- **GIVEN** a deferred single-app btrfs restore where `estimated_bytes + min(1 GiB, capacity / 100)` exceeds measured free space after seeding
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo exits with 1 before running the real restore or stopping any container, reports the estimated size to restore, reserve, total needed, and free space in binary units, removes `<data_dir>/.plex.restore-<time>`, and leaves `/opt/plex` untouched

#### Scenario: Multi-app and full restores keep upfront aggregate space checks

- **GIVEN** `data_dir` is on btrfs with less free space than the selected apps hold, and the user runs `holo restore latest` or `holo restore latest alpha beta`
- **WHEN** holo checks space during planning
- **THEN** holo fails with exit 1 before writing configuration, starting a restore helper, or changing any app

#### Scenario: Interrupting seeding, low-space check, restore, or remap exits cleanly

- **GIVEN** a seeded btrfs restore is seeding, running the low-space dry-run check, restoring, or remapping owners
- **WHEN** `holo restore` receives `SIGINT` or `SIGTERM`
- **THEN** holo stops promptly, removes `<data_dir>/.<name>.restore-<time>`, leaves the live folder and containers untouched, and exits with 130

## MODIFIED Requirements

### Requirement: Checks before any change

Before applying a plan, holo SHALL verify static `restic >= 0.18.0` and `RESTIC_PASSWORD`, read `manifest.toml` from `kind:config`, confirm selected snapshots exist in the target repo for registered services, and check `data_dir` free space (except deferred single-app btrfs restores). holo SHALL refuse incomplete runs, newer formats, subvolume roots, mounts in app folders, and repo overlaps. Failed checks change nothing. Planning recovers `backup-stopped` and sweeps helpers/snapshots first.

#### Scenario: Damaged archive

- **GIVEN** the selected Restic snapshot cannot be read or fails integrity verification
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails, names the app, and changes nothing

#### Scenario: Not enough room

- **GIVEN** `data_dir` has less free space than the selected apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails with the space needed and free, and changes nothing

#### Scenario: Run inside a selected app folder

- **GIVEN** `/opt/plex/repo` is a Restic repository passed via `--repo`
- **WHEN** the user runs `holo restore latest plex --repo /opt/plex/repo --discard-old`, with or without `--dry-run`
- **THEN** holo exits with 1 and reports that `/opt/plex` overlaps the repository
- **AND** holo leaves `/opt/plex` and the repository untouched

#### Scenario: App that failed in the run

- **GIVEN** `plex` failed in the newest run
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails, names `plex` and the run, and changes nothing

#### Scenario: Whole run with a failed app

- **GIVEN** the run contains a completed snapshot for `caddy` and a failed record for `plex`
- **WHEN** the user runs `holo restore latest`
- **THEN** holo restores the configuration, stacks, and `caddy`, warns that it skipped `plex`, and exits with 1

#### Scenario: App not in the run

- **WHEN** the user runs `holo restore latest nope`
- **THEN** holo fails, names `nope`, and changes nothing

#### Scenario: Service whose compose.yml links outside the stack

- **GIVEN** the `kind:config` snapshot holds the stack folder `beta` whose `compose.yml` is the relative link `../../shared/beta.yml`, and an app snapshot for `beta`
- **WHEN** the user runs `holo restore latest` on a new host without `shared/`
- **THEN** holo restores the link and the app data of `beta`

#### Scenario: Linked service named app

- **GIVEN** the `kind:config` snapshot holds the stack folder `app` whose `compose.yml` is the relative link `../../shared/app.yml`, and an app snapshot for `app`
- **WHEN** the user runs `holo restore latest` on a new host without `shared/`
- **THEN** holo restores the link and the app data of `app`, and does not take `app/` for the old layout

### Requirement: Restore an app

holo SHALL restore the full app snapshot into `<data_dir>/.<name>.restore-<time>` via `restic restore --no-cache` (`--no-lock` on local `/repo`; `--overwrite always` if seeded, else `--sparse`) with `--exclude-xattr security.* --exclude-xattr !security.capability`, keeping root metadata, capabilities, times, and remapped UID/GID. It SHALL stop all bound rw/ro containers, swap `<wrap>/apps/<name>` with `<live>`, keep `.<name>.replaced-<time>`, `rmdir` empty `<wrap>`, and restart them.

#### Scenario: App restored

- **GIVEN** the running container `plex` binds `/opt/plex/config` (writable or read-only)
- **WHEN** the user runs `holo restore latest plex`
- **THEN** `/opt/plex` holds the snapshot's files, the old folder is `/opt/.plex.replaced-<time>`, and `plex` runs again

#### Scenario: No folder yet

- **GIVEN** a new host without `/opt/plex`
- **WHEN** the user restores `plex`
- **THEN** holo moves the restored `<wrap>/apps/plex` to `/opt/plex`, removes `<wrap>`, and stops no container

#### Scenario: App folder is a mount point

- **GIVEN** `/opt/plex` is a mount point or a btrfs subvolume root
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails before any change and says it can't swap that folder

#### Scenario: Top folder keeps its owner

- **GIVEN** `/opt/dockflare` was owned by uid 1000 with mode `2750` and an ACL when backed up
- **WHEN** the user restores `dockflare`
- **THEN** `/opt/dockflare` keeps uid 1000, mode `2750`, and its ACL

#### Scenario: Recover containers after a killed restore

- **GIVEN** holo was killed while the containers of `plex` were stopped for a restore
- **WHEN** the user next runs `holo backup create` or `holo restore`
- **THEN** holo starts the containers it had stopped

#### Scenario: Signal during container recovery

- **GIVEN** a stop journal from an interrupted backup or restore, and Docker can start every container in it
- **WHEN** `holo restore` receives SIGTERM while it starts a container from the journal
- **THEN** holo finishes recovery, removes the journal, and exits with 130 before it applies any restore changes

#### Scenario: Leftover restore folders

- **GIVEN** `data_dir` holds a `.plex.restore-*` folder and a `.plex.replaced-*` folder
- **WHEN** the user next runs `holo restore`
- **THEN** holo notes `<path> is left from an interrupted restore; it holds an unfinished copy, or your old data if the restore stopped at its last step; check it before you remove it` for the `.plex.restore-*` folder
- **AND** it notes that the `.plex.replaced-*` folder holds old data from an earlier restore, and keeps both folders

### Requirement: Restore dry run

With `--dry-run`, `holo restore` SHALL run every check without starting a helper, then print what it would write, skip, refuse and move aside (including each app's size) and the containers it would stop. On a space shortfall, `--dry-run` SHALL print the plan, then warn and keep normal exit status for a deferred single-app btrfs restore or fail with exit 1 otherwise. It SHALL report stale snapshots and leave the config, app data, containers, and snapshots untouched.

#### Scenario: Plan only

- **WHEN** the user runs `holo restore latest --dry-run`
- **THEN** holo prints the plan, stops no container, and writes no restored file

#### Scenario: Dry run reports shortfall after printing the plan

- **GIVEN** `data_dir` has less free space than the selected apps need, and deferred single-app btrfs space checking does not apply
- **WHEN** the user runs `holo restore latest --dry-run`
- **THEN** holo prints each app's restore plan and size, reports the shortfall with a recovery hint, and exits with 1

#### Scenario: Dry run warns and exits 0 for an eligible single-app btrfs restore

- **GIVEN** `data_dir` is on btrfs, `/opt/plex` exists, and `plex`'s snapshot size exceeds free space
- **WHEN** the user runs `holo restore latest plex --dry-run`
- **THEN** holo prints the restore plan and containers to stop, warns that space is unconfirmed until live file reuse is checked before stopping containers, starts no helper container, and exits with 0

#### Scenario: Deferred dry run preserves exit 1 when another app failed in the run

- **GIVEN** `data_dir` is on btrfs, the run holds one completed app `plex` (existing live folder, larger than free space) and one failed app `sonarr`
- **WHEN** the user runs `holo restore latest --apps --dry-run`
- **THEN** holo warns about skipping `sonarr`, prints the plan for `plex`, warns that space is unconfirmed until live file reuse is checked, starts no helper container, and exits with 1

### Requirement: Free space in restore errors

When `data_dir` has too little free space for a restore, the error SHALL report needed and free space in binary units with one decimal (such as `38.2 GiB`), including the estimated logical size to restore, reserve, and total on deferred btrfs shortfalls. When an oversized live app blocks a multi-app or full btrfs restore, the hint SHALL suggest restoring that app individually to reuse unchanged live data.

#### Scenario: Not enough room in binary units

- **GIVEN** `data_dir` has less free space than the apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** the error gives both sizes in binary units

#### Scenario: Multi-app or full btrfs shortfall hints single-app restore

- **GIVEN** `data_dir` is on btrfs, `/opt/plex` exists, `plex` alone exceeds free space, and the user runs `holo restore latest`
- **WHEN** planning detects the shortfall
- **THEN** the error reports the sizes in binary units and suggests restoring `plex` individually to reuse unchanged live data on btrfs

### Requirement: Extract progress

While `restic restore` extracts an app snapshot, holo SHALL read Restic's JSON status updates and show restored bytes, total bytes, speed, and time left, clearing the line before `✓ restored <app>`. On a seeded btrfs restore, holo SHALL report seeding, verifying/space-checking, and restoring phases with independent meters tracking seeded, verified, and restored logical bytes, and log reused and restored totals before `✓ restored <app>` when live bytes were reused.

#### Scenario: Restore of a large app

- **GIVEN** a run whose `plex` snapshot holds 38.2 GiB of data and no live `/opt/plex` folder exists
- **WHEN** the user runs `holo restore <run> --apps plex` on a terminal
- **THEN** a progress line under `→ restoring plex` shows `of 38.2 GiB`, the speed, and the time left, and disappears before `✓ restored plex`

#### Scenario: Seeded btrfs restore logs reused and restored totals

- **GIVEN** `data_dir` is on btrfs and `/opt/plex` holds unchanged files matching the snapshot
- **WHEN** the user runs `holo restore <run> plex`
- **THEN** holo reports the seeding phase with progress, shows verifying/restoring progress for the logical bytes Restic processes, and logs the reused and restored byte totals in binary units before `✓ restored plex`
