## ADDED Requirements

### Requirement: Restore a run

`holo restore <run> [<address>…]` SHALL restore from a run, where `<run>` is `latest`, the name of a run in `backup_dir`, or the path of a run folder. Without an address, holo SHALL restore the config and stacks, then every app of the run in name order. With addresses, it SHALL restore only those apps. With `--config`, it SHALL restore only the config and stacks. It SHALL never run `up`, and SHALL end with a hint to run `holo docker up`.

#### Scenario: One app

- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores only `/opt/plex` from the newest complete run and leaves the config and every other app alone

#### Scenario: Whole run

- **WHEN** the user runs `holo restore 20261130T193000Z`
- **THEN** holo restores the config and stacks, then every app in that run, and ends with a hint to run `holo docker up`

### Requirement: Checks before any change

Before it changes anything, holo SHALL check the SHA-256 of every archive it needs against the manifest, check that `data_dir` has room for the apps, and check every address: the app must be in the run, and its service registered or in the run's stacks when the config is restored too. It SHALL refuse an incomplete run. On any failed check, holo SHALL change nothing.

#### Scenario: Damaged archive

- **GIVEN** `apps/plex.tar.zst` doesn't match its SHA-256
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails, names the archive, and changes nothing

#### Scenario: Not enough room

- **GIVEN** `data_dir` has less free space than the apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails with the space needed and free, and changes nothing

#### Scenario: App not in the run

- **WHEN** the user runs `holo restore latest nope`
- **THEN** holo fails, names `nope`, and changes nothing

### Requirement: Restore an app

holo SHALL unpack the app into `<data_dir>/.<name>.restore-<time>` while the app runs, keeping recorded owners, modes, times, extended attributes and ACLs. It SHALL then stop every running container that binds the app's folder or a path in it, rename the folder to `.<name>.replaced-<time>`, rename the new folder to `<name>`, and start the same containers. When the unpack fails, holo SHALL remove the new folder and change nothing else.

#### Scenario: App restored

- **GIVEN** the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** `/opt/plex` holds the archived files, the old folder is `/opt/.plex.replaced-<time>`, and `plex` runs again

#### Scenario: No folder yet

- **GIVEN** a new host without `/opt/plex`
- **WHEN** the user restores `plex`
- **THEN** holo moves the unpacked folder to `/opt/plex` and stops no container

#### Scenario: App folder is a mount point

- **GIVEN** `/opt/plex` is a mount point
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo fails before any change and says it can't swap a mount point

### Requirement: Old data kept aside

holo SHALL keep the replaced folder as `<data_dir>/.<name>.replaced-<time>` and name it in a note. With `--discard-old`, holo SHALL delete it after the containers run again.

#### Scenario: Discard the old copy

- **WHEN** the user runs `holo restore latest plex --discard-old`
- **THEN** no `.plex.replaced-*` folder is left after the restore

### Requirement: Restore the config and stacks

holo SHALL write the archived config file to the current config path and `env.toml` next to it, mode 0600, after it parses them as a config. It SHALL write each stack's files to its recorded path. When a stack was under the default `stacks_dir` of the backed-up host and the restored config sets no `stacks_dir`, holo SHALL put it under the current default `stacks_dir` and register that path.

#### Scenario: New host with another home folder

- **GIVEN** a run from a host where `HOME=/home/alice`, with the stack `media` at `/home/alice/holo/media` and no `stacks_dir` set, and a new host with `HOME=/home/bob` and no config file
- **WHEN** the user runs `holo restore <run>` on the new host
- **THEN** holo writes the config, writes `media` to `/home/bob/holo/media`, and registers it there

### Requirement: Existing config and stacks

holo SHALL skip a config file, `env.toml` or stack folder that is identical to the archived one, with a note. It SHALL refuse one that differs, naming it, unless `--overwrite-config` is given, in which case it SHALL rename the existing one to `<path>.replaced-<time>` first.

#### Scenario: Different config

- **GIVEN** a config file that differs from the archived one
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails before any change and names `--overwrite-config`

#### Scenario: Same host after data loss

- **GIVEN** the config and stacks match the run
- **WHEN** the user runs `holo restore latest`
- **THEN** holo notes that the config and stacks are unchanged, and restores the apps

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

With `--dry-run`, `holo restore` SHALL run every check, then print what it would write, skip, refuse and move aside, and the containers it would stop, and change nothing.

#### Scenario: Plan only

- **WHEN** the user runs `holo restore latest --dry-run`
- **THEN** holo prints the plan, stops no container, and writes no file
