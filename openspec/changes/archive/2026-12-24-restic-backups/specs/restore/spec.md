## ADDED Requirements

### Requirement: Repository selection for restore

`holo restore <run> [<address>…]` SHALL accept `--remote`, `--host <host>`, and `--repo <path>` (`--repo` conflicts with `--remote` but allows `--host`). Without `--repo`, `--host` implies `--remote`; with `--repo` and no `--host`, holo SHALL pick the repo's only host or fail listing its hosts. Without flags, holo follows `backup_keep_local` (remote when `0`, warning on leftover `<backup_dir>/repo`, else local). Remote restores fetch only selected snapshot chunks.

#### Scenario: Restore one app directly from remote under zero local retention

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is `r2:holo-backups`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo reads `rclone:r2:holo-backups/<host>/repo`, restores only `plex` into `/opt/plex`, and creates no local repository

#### Scenario: Restore from another host on a new machine

- **GIVEN** `backup_remote` is `r2:holo-backups` and `RESTIC_PASSWORD` is set on a new host with no local repository
- **WHEN** the user runs `holo restore 20261223T030000Z --host old-host`
- **THEN** holo reads `rclone:r2:holo-backups/old-host/repo`, restores the config, stacks, and apps, and prints the host preference review and deploy hint

#### Scenario: Restore from an explicit repository path

- **GIVEN** a Restic repository from `old-host` was copied to `/mnt/usb/repo` on `new-host`
- **WHEN** the user runs `holo restore 20261223T030000Z --repo /mnt/usb/repo plex` (or passes `--host old-host` if the repo holds multiple hosts)
- **THEN** holo selects `old-host` and restores `plex` from `/mnt/usb/repo`

## MODIFIED Requirements

### Requirement: Restore a run

`holo restore <run> [<address>…]` SHALL accept `latest` or a timestamp (`YYYYMMDDTHHMMSSZ`) from the chosen Restic repo, restoring config/stacks from promoted `kind:config` then completed `kind:app` snapshots (matched by `original.unwrap_or(id)` + tags) in name order. `--apps` restores apps only, `--config` config/stacks only, and addresses named apps only. With no address, failed apps warn and exit 1 after restoring the rest. holo SHALL never run `up`.

#### Scenario: One app

- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores only `/opt/plex` from the newest finished run's `plex` snapshot and leaves the config and every other app alone

#### Scenario: Whole run

- **WHEN** the user runs `holo restore 20261223T030000Z`
- **THEN** holo restores the config and stacks, then every completed app in that run

### Requirement: Checks before any change

Before applying a plan, holo SHALL verify static `restic >= 0.18.0` and `RESTIC_PASSWORD`, read `manifest.toml` from `kind:config`, confirm selected snapshots exist in the target repo for registered services, and check `data_dir` free space. holo SHALL refuse incomplete runs, newer formats, subvolume roots, mounts in app folders, and repo overlaps. Failed checks change nothing. Planning recovers `backup-stopped` and sweeps helpers/snapshots first.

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

holo SHALL restore the full app snapshot into `<data_dir>/.<name>.restore-<time>` via `restic restore --sparse --no-cache` (`--no-lock` on local `/repo`) with `--exclude-xattr security.* --exclude-xattr !security.capability`, keeping root metadata and remapping UID/GID with capabilities/times intact. It SHALL stop all bound containers (rw and ro), swap `<wrap>/apps/<name>` with `<live>`, keep `.<name>.replaced-<time>`, remove empty `<wrap>` via non-recursive `rmdir`, and restart them.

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

### Requirement: Owners on another host

holo SHALL restore owners as recorded, except when target owner differs from the run's recorded owner, where it SHALL remap recorded UID to target UID and recorded GID to target GID (keeping root and other IDs), preserving `security.capability`, setuid/setgid mode bits, and exact `atime`/`mtime`, with a note. Target owner is current config `uid`/`gid`, else the restoring user's IDs. Restored config gets target `uid`/`gid`.

#### Scenario: New host with another UID

- **GIVEN** a run from a host with `uid` 1000 and `gid` 1000 containing a binary with `security.capability`, and a new host where the restoring user is 1001:1001 with no config
- **WHEN** the user runs `holo restore <run>`
- **THEN** files owned by 1000:1000 belong to 1001:1001, `security.capability` and exact timestamps are preserved, root-owned files stay root's, and restored config has `uid` 1001 and `gid` 1001

#### Scenario: Same owner

- **GIVEN** the target owner matches the run's owner
- **WHEN** the user restores an app
- **THEN** every file keeps its recorded owner and holo notes no mapping

### Requirement: Staging directory cleanup on interrupted restore

When unpacking an app or stopping its containers fails or is interrupted strictly before `exchange` runs, holo SHALL recursively clean up the root-owned `.restore-*` staging wrapper it created (even while interrupted). Once `exchange` begins, holo SHALL never recursively delete `<wrap>` on error or interruption so swapped-out original live data inside `<wrap>` cannot be lost; only empty wrapper directories SHALL be removed via non-recursive `rmdir`.

#### Scenario: Interrupted unpack removes root-owned staging folder

- **GIVEN** `holo restore latest plex` is interrupted by Ctrl-C while restoring into `/opt/.plex.restore-<time>` before exchange
- **WHEN** holo finishes cleanup
- **THEN** `/opt/.plex.restore-<time>` is removed by the cleanup helper and `/opt/plex` is unchanged

#### Scenario: Failed post-exchange rename preserves original live data in wrapper

- **GIVEN** `exchange` swapped `<wrap>/apps/plex` with `/opt/plex`, and renaming the original directory to `/opt/.plex.replaced-<time>` fails
- **WHEN** holo handles the error
- **THEN** holo does not recursively delete `<wrap>` and preserves the original live data inside `<wrap>`

### Requirement: Safe unpacking

holo SHALL never follow symbolic links outside the staging directory while restoring, and SHALL write `kind:config` snapshot members only to the config file, `env.toml`, and registered stack folders. A refused or unsafe member path SHALL fail the restore before swapping any live folder or config file.

#### Scenario: Member outside the folder

- **GIVEN** a `kind:config` snapshot contains an unexpected path outside `config/` and `stacks/`
- **WHEN** the user restores that run
- **THEN** holo fails, writes nothing outside the allowed targets, and keeps the live config and app folders untouched

### Requirement: Extract progress

While `restic restore` extracts an app snapshot, holo SHALL read Restic's JSON status updates and show the progress line with restored bytes, total bytes, speed, and estimated time left, clearing the line before `✓ restored <app>`.

#### Scenario: Restore of a large app

- **GIVEN** a run whose `plex` snapshot holds 38.2 GiB of data
- **WHEN** the user runs `holo restore <run> --apps plex` on a terminal
- **THEN** a progress line under `→ restoring plex` shows `of 38.2 GiB`, the speed, and the time left, and disappears before `✓ restored plex`

### Requirement: Active configuration during app restore

Before applying a restore, holo SHALL refuse any selected app destination that would move or remove the active configuration file, `env.toml`, locks beside them, `locks`, `backup-stopped`, or `backup-state.toml`. It SHALL check both configured and resolved paths, exit with 1 naming the app and conflict, and leave live state intact, including in a dry run.

#### Scenario: Configuration inside an app

- **GIVEN** the active configuration and `env.toml` are under the live folder of `alpha`, directly or through a symbolic link
- **WHEN** the user runs `holo restore latest alpha --discard-old`, with or without `--dry-run`
- **THEN** holo refuses before replacing the folder or stopping a container

#### Scenario: A full restore would skip identical preferences

- **GIVEN** the backed-up configuration matches the live configuration inside the selected app
- **WHEN** the user runs `holo restore latest`
- **THEN** holo refuses even though the configuration itself needs no update

#### Scenario: Configuration beside an app

- **GIVEN** the configuration and its locks are in the parent of the live app folder
- **WHEN** the user restores that app
- **THEN** the shared parent alone does not prevent the restore

#### Scenario: An app would occupy a reserved path

- **GIVEN** the active configuration sits directly in the data folder
- **WHEN** a restore would put an app at `locks`, `backup-stopped`, or `backup-state.toml`
- **THEN** holo refuses that restore and preserves existing locks, recovery state, and backup state cache

### Requirement: Preserve nodatacow directories on btrfs restore

After applying restored config and stacks, when restoring an app onto btrfs with declared `holo.btrfs.nocow` paths (skipping silently if unreadable or non-btrfs), holo SHALL inspect snapshot entries via `restic ls --no-lock --json` and pre-create with `+C` only declared paths that exist as real directories under `<wrap>/apps/<app>`, passing `--exclude-xattr btrfs.*` for that app restore so `btrfs.compression` cannot conflict with `+C`.

#### Scenario: Full restore on a new btrfs host restores database files with +C

- **GIVEN** a new host whose `data_dir` `/opt` is btrfs with no prior config or stacks, and a remote run containing stack `media` (`plex` with `holo.btrfs.nocow: /config/Library/Databases`) and app snapshot `plex` (including a file carrying `btrfs.compression=zstd`)
- **WHEN** the user runs `holo restore <run> --remote`
- **THEN** holo restores the config and stacks first, confirms `config/Library/Databases` is a directory in the snapshot, pre-creates it with `+C`, passes `--exclude-xattr btrfs.*`, restores `plex`, and every database file inside it has `+C`

#### Scenario: Missing path or non-directory member in archive is not corrupted

- **GIVEN** `media/plex` declares `holo.btrfs.nocow: /config/Library/Databases`, and the snapshot either omits `config/Library/Databases` or records a symbolic link at that path
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** holo does not pre-create a directory there and restores the snapshot cleanly

#### Scenario: Restore onto ext4 skips nodatacow marking

- **GIVEN** `data_dir` `/opt` is on ext4 and `media/plex` declares `holo.btrfs.nocow`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores `/opt/plex` normally without setting `+C` or logging a warning
