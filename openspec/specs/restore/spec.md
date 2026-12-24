# restore Specification

## Purpose

Define how `holo restore` puts back one app, every app, or the preferences and stacks from a backup run, on the same host or a new one, after checks that change nothing when they fail, keeping the replaced data aside and the restored files' owners, modes, times and attributes.

## Requirements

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

### Requirement: Restore a run

`holo restore <run> [<address>…]` SHALL accept `latest` or a timestamp (`YYYYMMDDTHHMMSSZ`) from the chosen Restic repo, restoring config/stacks from promoted `kind:config` then completed `kind:app` snapshots (matched by `original.unwrap_or(id)` + tags) in name order. `--apps` restores apps only, `--config` config/stacks only, and addresses named apps only. With no address, failed apps warn and exit 1 after restoring the rest. holo SHALL never run `up`.

#### Scenario: One app

- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores only `/opt/plex` from the newest finished run's `plex` snapshot and leaves the config and every other app alone

#### Scenario: Whole run

- **WHEN** the user runs `holo restore 20261223T030000Z`
- **THEN** holo restores the config and stacks, then every completed app in that run

### Requirement: Addresses with a scope

`--apps` with addresses SHALL do the same as the addresses alone. `--config` with addresses SHALL be a usage error. The help of `ADDRESS` and `--apps` SHALL say that an address restores only app data.

#### Scenario: One app with --apps

- **WHEN** the user runs `holo restore latest media/plex --apps`
- **THEN** holo restores only the app data of `plex`, as without `--apps`

### Requirement: App names in restore

App names SHALL follow the backup app name rule. If an address uses an unsupported name, holo SHALL report the reason. A registered service with an unsupported app name SHALL NOT prevent restoring another app.

#### Scenario: Unsupported service folder name

- **GIVEN** the stack `media` contains `bad:name` and `my_app`, and the latest run contains an archive of `my_app`
- **WHEN** the user runs `holo restore latest media/my_app`
- **THEN** holo restores `my_app`

#### Scenario: App destination inside a restored stack

- **GIVEN** the config file is missing, `latest` registers the stack `media` at `/srv/media` with the same files that are on disk, and `data_dir` is `/srv/media`
- **WHEN** the user runs `holo restore latest` with or without `--dry-run`
- **THEN** holo exits with 1, reports that `/srv/media/alpha` overlaps `/srv/media`, and writes no config or app data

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

#### Scenario: App missing from selected run hints newest candidate run

- **GIVEN** the newest published run backed up only `tautulli` and an earlier published run `20261224T144305Z` for the same host is tagged with `plex`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails naming `plex`, the selected run, and `20261224T144305Z` as the newest candidate run tagged with `plex`, and changes nothing

#### Scenario: Service whose compose.yml links outside the stack

- **GIVEN** the `kind:config` snapshot holds the stack folder `beta` whose `compose.yml` is the relative link `../../shared/beta.yml`, and an app snapshot for `beta`
- **WHEN** the user runs `holo restore latest` on a new host without `shared/`
- **THEN** holo restores the link and the app data of `beta`

#### Scenario: Linked service named app

- **GIVEN** the `kind:config` snapshot holds the stack folder `app` whose `compose.yml` is the relative link `../../shared/app.yml`, and an app snapshot for `app`
- **WHEN** the user runs `holo restore latest` on a new host without `shared/`
- **THEN** holo restores the link and the app data of `app`, and does not take `app/` for the old layout

### Requirement: App destinations and registered stacks

When planning a restore, holo SHALL compare the real path of each selected app destination with the real paths of the stacks in the current and the restored configuration. It SHALL refuse a destination that equals, is inside, or contains a stack folder, even in a dry run. On overlap, holo SHALL name the app, the stack, and both paths, and tell the user to set `data_dir` outside the stacks and move the app data there. It SHALL exit with 1 before it stops a container or changes any file.

#### Scenario: App destination inside a stack

- **GIVEN** `latest` holds an archive for `alpha`, the stack `media` is registered at `/srv/media`, and `data_dir` is `/srv/media`
- **WHEN** the user runs `holo restore latest alpha` with or without `--dry-run`
- **THEN** holo exits with 1 and reports that `/srv/media/alpha` overlaps `/srv/media`
- **AND** holo leaves the stack files untouched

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

### Requirement: Restore app ACLs

holo SHALL keep recorded ACLs, including the app folder's. A member without a recorded ACL SHALL have none after the restore, also when `data_dir` has a default ACL.

#### Scenario: data_dir with a default ACL

- **GIVEN** `data_dir` has a default ACL and the archive includes members with and without recorded ACLs
- **WHEN** the user restores the app
- **THEN** each restored member has only its recorded ACLs, including the app folder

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

### Requirement: Auto-remove containers during restore

If any container selected to stop, including a namespace dependent, has Docker auto-remove (`--rm`) enabled or is paused, holo SHALL name it and fail after unpacking and before stopping a container or swapping folders. holo SHALL remove the unpacked copy. A dry run SHALL end with the same error.

#### Scenario: Restore with a container that Docker removes on stop

- **GIVEN** `job` runs with `--rm` and binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo unpacks the archive, names `job` in the error, removes the unpacked copy, and leaves `/opt/plex` and its containers alone

#### Scenario: Restore with a paused container

- **GIVEN** the paused container `worker` binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo names `worker` in the error, and leaves `/opt/plex` and its containers alone

### Requirement: Old data kept aside

holo SHALL keep the replaced folder as `<data_dir>/.<name>.replaced-<time>` and name it in a note. With `--discard-old`, holo SHALL delete it after the containers run again.

#### Scenario: Discard the old copy

- **WHEN** the user runs `holo restore latest plex --discard-old`
- **THEN** no `.plex.replaced-*` folder is left after the restore

### Requirement: Restore the config and stacks

holo SHALL write the archived config file to the current config path and `env.toml` next to it, mode 0600, after it parses them as a config. It SHALL write each stack's files to its recorded path and restore the archived folder modes. When a stack was under the default `stacks_dir` of the backed-up host and the restored config sets no `stacks_dir`, holo SHALL put it under the current default `stacks_dir` and register that path.

#### Scenario: Invalid archived config or environment file

- **GIVEN** the archived `config.toml` or `env.toml` fails validation
- **WHEN** holo checks the configuration before a restore
- **THEN** holo fails with `the archived config.toml or env.toml is not valid for this holo: <cause>` and omits `env.toml` values from the error

#### Scenario: Private staging folders

- **GIVEN** a stack whose `.env` has mode 0644 inside a folder that only its owner can enter
- **WHEN** holo restores the config and stacks, or checks them in a dry run
- **THEN** holo stages the files in folders with mode 0700, so no other local user can read them, and applies the archived mode of each stack folder after the copy

#### Scenario: New host with another home folder

- **GIVEN** a run from a host where `HOME=/home/alice`, with the stack `media` at `/home/alice/holo/media` and no `stacks_dir` set, and a new host with `HOME=/home/bob` and no config file
- **WHEN** the user runs `holo restore <run>` on the new host
- **THEN** holo writes the config, writes `media` to `/home/bob/holo/media`, and registers it there

### Requirement: Existing config and stacks

holo SHALL skip identical config files and stack folders, ignoring skipped archive entries and unreadable live entries in stack comparisons. A skipped entry SHALL never hide a member that the archive holds. To replace a different file or stack, holo SHALL require `--overwrite-config` and first rename the old copy to `<path>.replaced-<time>`. If an identical config file needs only new target owner IDs, holo SHALL keep the old file aside and write the IDs.

#### Scenario: Different config

- **GIVEN** a config file that differs from the archived one
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails before any change and names `--overwrite-config`

#### Scenario: Same host after data loss

- **GIVEN** the config and stacks match the run
- **WHEN** the user runs `holo restore latest`
- **THEN** holo notes that the config and stacks are unchanged, and restores the apps

#### Scenario: Skipped member whose name is not UTF-8

- **GIVEN** a stack folder with a Unix socket whose name has a byte that is not UTF-8, which the backup skipped and listed in the manifest with U+FFFD
- **WHEN** the user runs `holo restore latest --config` and the stack has not changed
- **THEN** holo ignores the socket in the comparison and skips the stack as identical

#### Scenario: Skipped member beside an archived file

- **GIVEN** a stack folder with a Unix socket `sock\xe8`, which the backup skipped and listed with U+FFFD, and a regular file `sock\xe9`, which it archived, where the escapes are bytes that are not UTF-8
- **WHEN** the regular file is deleted and the user runs `holo restore latest --config`
- **THEN** holo fails before any change and names `--overwrite-config`, and with that option it restores the file

### Requirement: Review a new host

After it restores the config, holo SHALL list the preferences that depend on the host, `hostname`, `public_ip`, `lan_ip`, `uid`, `gid`, `docker_gid` and `data_dir`, with their restored values, and say to check them with `holo config` before `holo docker up`.

#### Scenario: Preferences listed

- **WHEN** holo restores a config
- **THEN** it lists each of those preferences with its value

### Requirement: Safe unpacking

holo SHALL never follow symbolic links outside the staging directory while restoring, and SHALL write `kind:config` snapshot members only to the config file, `env.toml`, and registered stack folders. A refused or unsafe member path SHALL fail the restore before swapping any live folder or config file.

#### Scenario: Member outside the folder

- **GIVEN** a `kind:config` snapshot contains an unexpected path outside `config/` and `stacks/`
- **WHEN** the user restores that run
- **THEN** holo fails, writes nothing outside the allowed targets, and keeps the live config and app folders untouched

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

### Requirement: Deploy hint

`holo restore` SHALL end with a `holo docker up` hint only when needed:
- when it wrote config or stack files, hint `holo docker up` to deploy them;
- otherwise, when restored enabled apps in enabled stacks had no running container to restart, hint `holo docker up <stack>…` for those enabled apps and stacks (omitting disabled services and stacks).

Dry runs and interrupted restores SHALL print no hint.

#### Scenario: New host

- **WHEN** the user runs `holo restore 20261130T193000Z` on a host without the run's config
- **THEN** holo ends with a hint to run `holo docker up` to deploy the restored stacks

#### Scenario: App restarted

- **GIVEN** the running container `plex` binds `/opt/plex`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo stops and starts `plex` and prints no `holo docker up` hint

#### Scenario: App without a container

- **GIVEN** no container binds `/opt/plex`, an enabled service of the enabled registered stack `media`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo ends with a hint to run `holo docker up media` to start `plex`

#### Scenario: Disabled service without a container

- **GIVEN** no container binds `/opt/plex`, and `media/plex` or stack `media` is marked `.disabled`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo prints no `holo docker up` hint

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

### Requirement: Atomic config and stack replacement

When replacing an existing config file or stack directory under `--overwrite-config`, holo SHALL swap the staged replacement with the live target atomically (exchanging paths in place when supported, falling back to two-step rename only when unsupported) before moving the old copy to `<path>.replaced-<time>`. If staging aborts, holo SHALL restore writable permissions on read-only staged directories before removing them.

#### Scenario: Interrupted config restore leaves live config intact

- **GIVEN** `--overwrite-config` replaces an existing config file or stack directory
- **WHEN** the staged directory is swapped into place
- **THEN** the target path never disappears between the old copy and the restored copy, and read-only staged folders clean up cleanly on abort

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

### Requirement: Report leftover nocow migration folders on restore

When `holo restore` inspects `data_dir` for leftover hidden directories, it SHALL also note any `.<name>.nocow-old-*` directories left from a `--keep-old` or failed `holo system btrfs nocow` run.

#### Scenario: Leftover nocow-old directory is noted

- **GIVEN** `data_dir` holds `.plex.nocow-old-20261201T030000Z`
- **WHEN** the user runs `holo restore latest plex --dry-run`
- **THEN** holo notes that `.plex.nocow-old-20261201T030000Z` holds old Copy-on-Write data from an earlier `nocow` migration and can be removed when no longer needed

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
