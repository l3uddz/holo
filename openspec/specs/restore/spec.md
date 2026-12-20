# restore Specification

## Purpose

Define how `holo restore` puts back one app, every app, or the preferences and stacks from a backup run, on the same host or a new one, after checks that change nothing when they fail, keeping the replaced data aside and the restored files' owners, modes, times and attributes.

## Requirements

### Requirement: Restore a run

`holo restore <run> [<address>…]` SHALL accept `latest`, a run name, or a run folder path. By default it SHALL restore config and stacks, then completed apps in name order. `--apps` SHALL restore only completed apps, `--config` only config and stacks, and addresses only the named apps. With no address, any failed app in scope SHALL produce a warning and exit status 1 after the rest restore. holo SHALL never run `up`.

#### Scenario: One app

- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores only `/opt/plex` from the newest complete run and leaves the config and every other app alone

#### Scenario: Whole run

- **WHEN** the user runs `holo restore 20261130T193000Z`
- **THEN** holo restores the config and stacks, then every app in that run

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

Before applying a plan, holo SHALL check hashes and free space. Selected apps SHALL have completed archives and registered services in the current or restored stacks. holo SHALL refuse incomplete or newer runs, app subvolume roots, and mounts at or in app folders. It SHALL refuse selected app folders that overlap the run, even in a dry run. Failed checks SHALL leave live data and config intact. Before planning, holo SHALL recover the stop journal and sweep helpers and snapshots as for backup.

#### Scenario: Damaged archive

- **GIVEN** `apps/plex.tar.zst` doesn't match its SHA-256
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails, names the archive, and changes nothing

#### Scenario: Not enough room

- **GIVEN** `data_dir` has less free space than the apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails with the space needed and free, and changes nothing

#### Scenario: Run inside a selected app folder

- **GIVEN** `/opt/plex/backup-run` is a completed backup run for `plex`
- **WHEN** the user runs `holo restore /opt/plex/backup-run plex --discard-old`, with or without `--dry-run`
- **THEN** holo exits with 1 and reports `restore destination /opt/plex overlaps the backup run`
- **AND** holo leaves the app and run folders untouched

#### Scenario: App that failed in the run

- **GIVEN** `plex` failed in the newest run
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails, names `plex` and the run, and changes nothing

#### Scenario: Whole run with a failed app

- **GIVEN** the run contains a completed archive for `caddy` and a failed archive for `plex`
- **WHEN** the user runs `holo restore latest`
- **THEN** holo restores the configuration, stacks and `caddy`, warns that it skipped `plex`, and exits with 1

#### Scenario: App not in the run

- **WHEN** the user runs `holo restore latest nope`
- **THEN** holo fails, names `nope`, and changes nothing

#### Scenario: Service whose compose.yml links outside the stack

- **GIVEN** the run holds the stack folder `beta` whose `compose.yml` is the relative link `../../shared/beta.yml`, and app data for `beta`
- **WHEN** the user runs `holo restore latest` on a new host without `shared/`
- **THEN** holo restores the link and the app data of `beta`

#### Scenario: Linked service named app

- **GIVEN** the run holds the stack folder `app` whose `compose.yml` is the relative link `../../shared/app.yml`, and app data for `app`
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

holo SHALL unpack the app into `<data_dir>/.<name>.restore-<time>` while the app runs. It SHALL keep recorded owners, modes, exact times and extended attributes, including the app folder's. It SHALL skip `security.*` attributes except `security.capability`. It SHALL then stop containers that bind the folder or a path in it and their namespace dependents, swap the folders atomically, keep the old one as `.<name>.replaced-<time>`, and start them. A failed unpack SHALL change nothing else.

#### Scenario: App restored

- **GIVEN** the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** `/opt/plex` holds the archived files, the old folder is `/opt/.plex.replaced-<time>`, and `plex` runs again

#### Scenario: No folder yet

- **GIVEN** a new host without `/opt/plex`
- **WHEN** the user restores `plex`
- **THEN** holo moves the unpacked folder to `/opt/plex` and stops no container

#### Scenario: App folder is a mount point

- **GIVEN** `/opt/plex` is a mount point or a btrfs subvolume root
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails before any change and says it can't swap that folder

#### Scenario: Top folder keeps its owner

- **GIVEN** `/opt/dockflare` was owned by uid 1000 with mode 2750 when backed up
- **WHEN** the user restores `dockflare`
- **THEN** `/opt/dockflare` is owned by uid 1000 with mode 2750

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

holo SHALL restore owners as recorded, except that when the target owner differs from the run's recorded owner, it SHALL give the target UID to files of the recorded UID and the target GID to files of the recorded GID, with a note. The target is the current config's `uid` and `gid`, else the restoring user's IDs. A config restored in the same command SHALL get the target `uid` and `gid`.

#### Scenario: New host with another UID

- **GIVEN** a run from a host with `uid` 1000 and `gid` 1000, and a new host where the restoring user is 1001:1001 and no config exists
- **WHEN** the user runs `holo restore <run>`
- **THEN** files owned by 1000:1000 belong to 1001:1001, root-owned files stay root's, and the restored config has `uid` 1001 and `gid` 1001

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

holo SHALL refuse an archive member whose path is absolute or contains `..`, never follow a link while it unpacks, and write the config archive's members only to the config file, `env.toml` and the stack folders. A refused member SHALL fail the restore of that archive before its folder is swapped in.

#### Scenario: Member outside the folder

- **GIVEN** an app archive with the member `../etc/passwd`
- **WHEN** the user restores that app
- **THEN** holo fails, writes nothing outside the new folder, and keeps the live folder

### Requirement: Restore dry run

With `--dry-run`, `holo restore` SHALL run every check, then print what it would write, skip, refuse and move aside and the containers it would stop. It SHALL report stale snapshots and leave the config, app data, containers, and snapshots untouched.

#### Scenario: Plan only

- **WHEN** the user runs `holo restore latest --dry-run`
- **THEN** holo prints the plan, stops no container, and writes no restored file

### Requirement: Deploy hint

`holo restore` SHALL end with a hint to run `holo docker up` only when it is needed:
- when it wrote any config or stack file, the hint SHALL be to deploy the restored stacks;
- otherwise, when a restored app had no running container to restart, the hint SHALL name those apps and the registered stacks that hold them, as `holo docker up <stack>…`.

Otherwise it SHALL print no hint. A dry run or an interrupted restore SHALL print no hint.

#### Scenario: New host

- **WHEN** the user runs `holo restore 20261130T193000Z` on a host without the run's config
- **THEN** holo ends with a hint to run `holo docker up` to deploy the restored stacks

#### Scenario: App restarted

- **GIVEN** the running container `plex` binds `/opt/plex`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo stops and starts `plex` and prints no `holo docker up` hint

#### Scenario: App without a container

- **GIVEN** no container binds `/opt/plex`, a service of the registered stack `media`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo ends with a hint to run `holo docker up media` to start `plex`

### Requirement: Free space in restore errors

When `data_dir` has too little free space for a restore, the error SHALL give the space needed and the space free in binary units with one decimal, such as `38.2 GiB`.

#### Scenario: Not enough room in binary units

- **GIVEN** `data_dir` has less free space than the apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** the error gives both sizes in binary units

### Requirement: Extract progress

While holo extracts an app's archive, it SHALL show the progress line of the `backup` capability, counting the archive bytes that holo has fed to the helper, with the archive's size in the manifest as the exact total.

#### Scenario: Restore of a large app

- **GIVEN** a run whose archive of `plex` is 38.2 GiB
- **WHEN** the user runs `holo restore <run> --apps plex` on a terminal
- **THEN** a progress line under `→ extracting plex` shows `of 38.2 GiB`, the speed and the time left, and disappears before `✓ restored plex`

### Requirement: Active configuration during app restore

Before applying a restore, holo SHALL refuse any selected app destination that would move or remove the active configuration file, `env.toml` or locks beside them. It SHALL also protect the stack lock folder, the stop recovery journal, and `backup-last-run.toml`. It SHALL check the locations of the entries and their resolved paths. It SHALL exit with 1, name the app and the conflict and leave the live configuration, containers and app data alone. The same check SHALL apply to a dry run.

#### Scenario: Configuration inside an app

- **GIVEN** the active configuration and `env.toml` are under the live folder of `alpha`, directly or through a symbolic link
- **WHEN** the user runs `holo restore latest alpha --discard-old`, with or without `--dry-run`
- **THEN** holo refuses before replacing the folder or stopping a container

#### Scenario: A full restore would skip identical preferences

- **GIVEN** the archived configuration matches the live configuration inside the selected app
- **WHEN** the user runs `holo restore latest`
- **THEN** holo refuses even though the configuration itself needs no update

#### Scenario: Configuration beside an app

- **GIVEN** the configuration and its locks are in the parent of the live app folder
- **WHEN** the user restores that app
- **THEN** the shared parent alone does not prevent the restore

#### Scenario: An app would occupy a reserved path

- **GIVEN** the active configuration sits directly in the data folder
- **WHEN** a restore would put an app at the stack lock folder `locks`, the journal path `backup-stopped`, or the cache path `backup-last-run.toml`
- **THEN** holo refuses that restore and preserves existing locks, recovery state, and estimate cache

### Requirement: Staging directory cleanup on interrupted restore

When unpacking an app or stopping its containers fails or is interrupted before swap, holo SHALL clean up any root-owned `.restore-*` staging folder it created (even while interrupted) so failed restores leave no leftover staging directories behind. If both the folder exchange and container restart fail, holo SHALL still log the exchange error.

#### Scenario: Interrupted unpack removes root-owned staging folder

- **GIVEN** `holo restore latest plex` is interrupted by Ctrl-C while unpacking into `/opt/.plex.restore-<time>`
- **WHEN** holo finishes cleanup
- **THEN** `/opt/.plex.restore-<time>` is removed by the cleanup helper and `/opt/plex` is unchanged

### Requirement: Atomic config and stack replacement

When replacing an existing config file or stack directory under `--overwrite-config`, holo SHALL swap the staged replacement with the live target atomically (exchanging paths in place when supported, falling back to two-step rename only when unsupported) before moving the old copy to `<path>.replaced-<time>`. If staging aborts, holo SHALL restore writable permissions on read-only staged directories before removing them.

#### Scenario: Interrupted config restore leaves live config intact

- **GIVEN** `--overwrite-config` replaces an existing config file or stack directory
- **WHEN** the staged directory is swapped into place
- **THEN** the target path never disappears between the old copy and the restored copy, and read-only staged folders clean up cleanly on abort

### Requirement: Preserve nodatacow directories on btrfs restore

After applying restored config and stacks, when restoring an app onto btrfs, holo SHALL resolve its `holo.btrfs.nocow` relative paths from the post-restore config (skipping silently if unreadable or non-btrfs). Extraction SHALL NOT pre-create absent paths; when unpacking a directory at or beneath a declared path—or creating missing parents for a child beneath one—holo SHALL set `+C` before unpacking children, and SHALL skip `btrfs.*` xattrs on entries at or beneath marked paths.

#### Scenario: Full restore on a new btrfs host restores database files with +C

- **GIVEN** a new host whose `data_dir` `/opt` is btrfs and has no prior `config.toml` or stacks, and a run containing stack `media` (`plex` with `holo.btrfs.nocow: /config/Library/Databases`) and app archive `plex`
- **WHEN** the user runs `holo restore <run>`
- **THEN** holo restores the config and stacks first, resolves `plex`'s `holo.btrfs.nocow` paths from the restored config, sets `+C` on `config/Library/Databases` as it is unpacked, and restores every database file inside it with `+C`

#### Scenario: Missing path or non-directory member in archive is not corrupted

- **GIVEN** `media/plex` declares `holo.btrfs.nocow: /config/Library/Databases`, and the archive either omits `config/Library/Databases` or records a symbolic link at that path
- **WHEN** the user runs `holo restore latest plex` on btrfs
- **THEN** holo succeeds without failing as a duplicate archive member and without leaving a stray empty `Databases` directory

#### Scenario: Restore onto ext4 skips nodatacow marking

- **GIVEN** `data_dir` `/opt` is on ext4 and `media/plex` declares `holo.btrfs.nocow`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo unpacks and restores `/opt/plex` normally without setting `+C` or logging a warning

### Requirement: Report leftover nocow migration folders on restore

When `holo restore` inspects `data_dir` for leftover hidden directories, it SHALL also note any `.<name>.nocow-old-*` directories left from a `--keep-old` or failed `holo system btrfs nocow` run.

#### Scenario: Leftover nocow-old directory is noted

- **GIVEN** `data_dir` holds `.plex.nocow-old-20261201T030000Z`
- **WHEN** the user runs `holo restore latest plex --dry-run`
- **THEN** holo notes that `.plex.nocow-old-20261201T030000Z` holds old Copy-on-Write data from an earlier `nocow` migration and can be removed when no longer needed
