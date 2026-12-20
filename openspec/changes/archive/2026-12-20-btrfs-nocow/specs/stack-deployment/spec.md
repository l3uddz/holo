# Spec Delta: stack-deployment

## ADDED Requirements

### Requirement: Validate holo.btrfs.nocow on config and up

During `holo docker config` and before bind-mount preparation on `holo docker up`, holo SHALL validate every service's `holo.btrfs.nocow` label regardless of filesystem type. Invalid syntax SHALL fail the command before any directory creation or Docker change without echoing the raw value. Valid paths that do not map to a writable bind mount strictly inside `data_dir` (including shadowed mounts) SHALL warn and be skipped. `holo docker config` SHALL NOT create directories or change inode flags.

#### Scenario: Invalid holo.btrfs.nocow fails config and up before bind mounts

- **GIVEN** a service sets `holo.btrfs.nocow` to a relative path `db/data`
- **WHEN** the user runs `holo docker config` or `holo docker up`
- **THEN** holo fails with an error naming the service and line 1 without echoing `db/data`
- **AND** holo creates no bind-mount or `nodatacow` directories and runs no `docker compose pull` or `up -d`

#### Scenario: Config does not create nodatacow directories

- **GIVEN** `data_dir` is on btrfs and a service declares `holo.btrfs.nocow: /config/db` under bind `/opt/app/config` → `/config`
- **WHEN** the user runs `holo docker config`
- **THEN** holo logs `configuration is valid` and does not create `/opt/app/config/db`

### Requirement: Prepare btrfs nodatacow directories on up

After bind mounts on `up`, holo SHALL check each resolved `holo.btrfs.nocow` target via `fstatfs` on its deepest existing ancestor (skipped if host checks are skipped). Non-btrfs targets SHALL skip quietly without warnings or nested dirs. On btrfs, holo SHALL create missing targets (`0750`, no symlinks below bind source), set `+C` on targets and subdirs (clearing `COMPR`/`NOCOMP` first, never flagging parents), and log counts. Per-target filesystem errors SHALL warn without failing `up`.

#### Scenario: Fresh deploy on btrfs creates directory and sets +C

- **GIVEN** `data_dir` `/opt` is on btrfs and service `plex` binds `/opt/plex/config` → `/config` with `holo.btrfs.nocow: /config/Library/Databases`
- **WHEN** the user runs `holo docker up` before `plex` has started
- **THEN** holo creates `/opt/plex/config/Library/Databases` with mode `0750` and sets `+C` on `Databases` before `docker compose … up -d`
- **AND** `/opt/plex/config/Library` does not receive `+C`

#### Scenario: Non-btrfs target or submount is a clean no-op

- **GIVEN** `data_dir` `/opt` is on ext4, OR `/opt` is on btrfs with an ext4 mount at `/opt/plex/config`
- **WHEN** the user runs `holo docker up` for `plex` with `holo.btrfs.nocow: /config/Library/Databases`
- **THEN** holo does not create `/opt/plex/config/Library/Databases`, logs no `nodatacow` warning or error, and deploys normally

#### Scenario: Per-target filesystem errors warn without failing up

- **GIVEN** a btrfs target traverses a symlink below its bind source, lives on a read-only or zoned filesystem, or is owned by another user (`EPERM`/`EACCES`)
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs a warning explaining the issue without aborting `up`, and continues deploying

### Requirement: Warn about existing Copy-on-Write or unreadable files on up

On btrfs `up`, holo SHALL scan regular files inside each prepared target (capped at 10,000 entries) without modifying files. For files lacking `+C`, holo SHALL warn with service, path, count, apparent size, and `holo system btrfs nocow <service>`. For unreadable foreign-owned folders or capped scans, holo SHALL report them as not checked rather than missing `+C`, suggesting `--dry-run`.

#### Scenario: Existing Copy-on-Write files trigger a warning without modification

- **GIVEN** `data_dir` `/opt` is on btrfs and `/opt/plex/config/Library/Databases` holds 2 regular files without `+C`
- **WHEN** the user runs `holo docker up`
- **THEN** holo sets `+C` on `Databases`, leaves the files untouched, warns that 2 existing files lack `+C` with their size and `holo system btrfs nocow`, and completes `up`

#### Scenario: Foreign-owned unreadable directory is reported as not checked

- **GIVEN** `/opt/db/pgdata` on btrfs has mode `0700` owned by UID 999
- **WHEN** an unprivileged user runs `holo docker up`
- **THEN** holo warns that `/opt/db/pgdata` could not be checked due to permissions (not that it lacks `+C`) and suggests `holo system btrfs nocow <service> --dry-run`
