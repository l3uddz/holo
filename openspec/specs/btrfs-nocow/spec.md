# btrfs-nocow Specification

## Purpose

Define the declarative `holo.btrfs.nocow` Compose label contract and the opt-in `holo system btrfs nocow` command that safely migrates existing Copy-on-Write directories to btrfs `nodatacow` (`+C`).

## Requirements

### Requirement: Declarative nodatacow label

A Compose service MAY set `holo.btrfs.nocow` to one or more absolute container directory paths, one per non-empty line (whitespace-only lines are ignored). Setting the label to an empty string or `none` SHALL disable it. Each entry SHALL start with `/`, SHALL NOT normalize to `/`, and SHALL contain no `..` component or NUL byte (consecutive `/` and `.` components normalize away). Invalid syntax SHALL fail naming the service and line number without echoing the raw value.

#### Scenario: Multiline database paths and normalization

- **GIVEN** a service sets `holo.btrfs.nocow` to `/config/db/` and `/config/./wal` on separate lines with a blank line between them
- **WHEN** holo parses the label
- **THEN** holo normalizes and accepts `/config/db` and `/config/wal`

#### Scenario: Disabled in a local override

- **GIVEN** a service overrides `holo.btrfs.nocow` to `none` or an empty string
- **WHEN** holo parses the label
- **THEN** holo treats the service as declaring no `nodatacow` directories

#### Scenario: Invalid relative or traversal path

- **GIVEN** a service sets `holo.btrfs.nocow` with `../secret-dir` on line 1
- **WHEN** holo validates the label
- **THEN** holo fails with an error naming the service and line 1
- **AND** neither stdout nor stderr contains `secret-dir`

### Requirement: Container-to-host path resolution

holo SHALL match each container path against the longest `target` prefix across all mounts of the service (binds, named volumes, and `tmpfs`). Only when the winning mount is a writable bind whose canonical `source` puts the path strictly inside canonical `data_dir` without `..` SHALL holo keep it, pruning nested descendants. Shadowed, read-only, or outside-`data_dir` paths SHALL warn (masking stored `holo env` values) and be skipped.

#### Scenario: Longest mount prefix wins and shadowing mounts block fallback

- **GIVEN** `data_dir` is `/opt` and a service has writable bind `/opt/app/config` → `/config`, writable bind `/opt/app/db` → `/config/db`, and `tmpfs` at `/config/tmp`
- **WHEN** the service declares `/config/db/data` and `/config/tmp/work`
- **THEN** holo resolves `/config/db/data` to `/opt/app/db/data`
- **AND** holo warns that `/config/tmp/work` is shadowed by a non-writable-bind mount and skips it

#### Scenario: Read-only mount or path outside data_dir

- **GIVEN** `data_dir` is `/opt` and a service declares `/readonly/db` on a read-only bind or `/external/db` bound to `/srv/other`
- **WHEN** holo resolves the label
- **THEN** holo warns that the path does not map to a writable bind mount under `/opt` and skips it

#### Scenario: Overlapping nested paths and symlinked bind source

- **GIVEN** `/opt/alias` links to `/opt/app`, and a service binds `/opt/alias/config` → `/config` with `holo.btrfs.nocow` declaring `/config/db` and `/config/db/wal`
- **WHEN** holo resolves the label
- **THEN** holo canonicalizes the bind source to `/opt/app/config` and keeps only `/opt/app/config/db`

### Requirement: Opt-in migration command

`holo system btrfs nocow <service> [--dry-run] [--keep-old]` SHALL target one registered service (`name` or `stack/name`) and convert its declared `holo.btrfs.nocow` directories under `data_dir` to `+C`. It SHALL take the backup and stack locks and recover any pending stop journal first. Per target, non-btrfs paths and paths where every directory and regular file already has `+C` SHALL be skipped; if no target needs conversion, holo SHALL stop no container and exit 0.

#### Scenario: Non-btrfs target filesystem

- **GIVEN** `media/plex`'s declared target sits on ext4 (either because `data_dir` is ext4 or the target lies on an ext4 submount under btrfs `data_dir`)
- **WHEN** the user runs `holo system btrfs nocow media/plex`
- **THEN** holo notes that the target is not on btrfs, stops no container, changes no file, and exits 0

#### Scenario: Directory and files already marked nodatacow

- **GIVEN** `media/plex`'s declared directory on btrfs (including one owned by another UID such as `999`) and all regular files inside it already have `+C`
- **WHEN** the user runs `holo system btrfs nocow media/plex`
- **THEN** holo inspects it via the read-only helper, notes that it is already `nodatacow`, stops no container, and exits 0

### Requirement: Migration pre-flight checks

Before stopping containers or writing to disk, holo SHALL inspect targets (using a read-only helper) and refuse missing paths, symlinks, mount points, subvolume roots, nested mounts/subvolumes, immutable/append-only or special files (sockets, FIFOs, devices), leftover `.nocow-stage-*` siblings, overlaps with config/locks/stacks/`backup_dir`, low per-filesystem free space, or affected `--rm`, paused, or writable broad-bind containers.

#### Scenario: Insufficient free space summed across targets

- **GIVEN** a service declares two targets on the same btrfs filesystem totalling 20 GiB uncompressed with 15 GiB free
- **WHEN** the user runs `holo system btrfs nocow` for that service
- **THEN** holo fails with the required uncompressed size and available free space before stopping any container or creating staging files

#### Scenario: Target is a subvolume root, symlink, or has a leftover staging folder

- **GIVEN** a declared target is a symlink or btrfs subvolume root, or its parent already holds a `.<name>.nocow-stage-*` directory from a killed run
- **WHEN** the user runs `holo system btrfs nocow` for its service
- **THEN** holo refuses before stopping any container, explains what any leftover staging folder may hold, and leaves all directories untouched

#### Scenario: Auto-remove, paused, or broad-writable container blocks migration

- **GIVEN** a running `--rm` container or paused container binds `/opt/plex/config`, or a container has a writable bind of `/opt`
- **WHEN** the user runs `holo system btrfs nocow media/plex`
- **THEN** holo names that container, fails before stopping any container, and leaves live data untouched

#### Scenario: Special file blocks migration before stopping containers

- **GIVEN** a declared btrfs target directory contains a Unix socket, FIFO, or device node
- **WHEN** the user runs `holo system btrfs nocow` for its service (with or without `--dry-run`)
- **THEN** holo refuses before stopping any container or copying files, naming the unsupported special file count

### Requirement: Dry-run migration preview

`holo system btrfs nocow <service> --dry-run` SHALL run the pre-flight checks (including read-only helper inspection for foreign-owned folders) without stopping containers or modifying files. It SHALL report each target directory, its non-`+C` file count and uncompressed size, required versus available free space per filesystem, and the containers that would be stopped and restarted.

#### Scenario: Dry-run on an existing Copy-on-Write database directory

- **GIVEN** `media/plex` is running on btrfs and its `Databases` directory holds 4 non-`+C` files totalling 8.0 GiB with 50 GiB free
- **WHEN** the user runs `holo system btrfs nocow media/plex --dry-run`
- **THEN** holo prints the directory, file count, uncompressed size, free space, and `plex` as a container to stop
- **AND** holo stops no container, changes no files, and exits 0

### Requirement: Safe copy, verification, and atomic swap

While containers are stopped, the helper SHALL re-check targets on `O_NOFOLLOW` fds, create a `0700` `+C` stage, copy without reflinks (keeping in-target hard links, symlinks, owners, modes, ACLs, times, and xattrs except `btrfs.*` and `security.*` other than `security.capability`; external links copy independently; sparse files become dense), verify `+C`, counts, and sizes, sync, and swap via `RENAME_EXCHANGE`. Pre-swap failures SHALL remove staging and keep live data intact.

#### Scenario: Successful migration converts existing files to nodatacow

- **GIVEN** `media/plex`'s `Databases` directory on btrfs contains non-`+C` files (including files owned by another UID)
- **WHEN** the user runs `holo system btrfs nocow media/plex`
- **THEN** holo stops `plex`, copies `Databases` into a `+C` staging folder without reflinks, verifies `+C` and sizes, swaps it atomically into place, and restarts `plex`
- **AND** every directory and regular file in `Databases` has `+C` with preserved metadata

#### Scenario: Failure during copy leaves live data untouched

- **GIVEN** copying fails with out-of-space or an interrupt before the swap
- **WHEN** `holo system btrfs nocow media/plex` aborts
- **THEN** holo removes the staging folder, restarts `plex`, leaves the original `Databases` directory unchanged, and exits non-zero

### Requirement: Container stop, private old-copy layout, and cleanup

holo SHALL stop running containers whose canonical bind inside `data_dir` overlaps any target (ancestor or descendant, writable or read-only, ignoring `holo.backup.stop`) plus `container:` dependents, using the stop journal. Old copies SHALL move into one `0700` `<data_dir>/.<app>.nocow-old-<time>/` folder as numbered subfolders (or a `0700` sibling wrapper on `EXDEV`), removed only after clean restart unless `--keep-old` was given.

#### Scenario: Ancestor bind stops the service container

- **GIVEN** `plex` binds `/opt/plex/config` → `/config` and targets `/opt/plex/config/Library/Databases`
- **WHEN** the user runs `holo system btrfs nocow media/plex`
- **THEN** holo stops `plex` before copying and restarts `plex` after the swap

#### Scenario: Multi-target migration uses private 0700 old-copy folder without collision

- **GIVEN** a service declares two targets `/config/db` and `/config/wal` under `/opt/app/config`
- **WHEN** the user runs `holo system btrfs nocow apps/app --keep-old`
- **THEN** holo places both old copies as distinct numbered subfolders inside one mode `0700` `/opt/.app.nocow-old-<time>/` folder outside `/opt/app`
- **AND** without `--keep-old`, holo deletes `/opt/.app.nocow-old-<time>/` once all stopped containers restart cleanly

#### Scenario: Partial failure across multiple targets or failed restart keeps old copies

- **GIVEN** a service has two targets and the second target fails before swap, or `docker start` fails after swap
- **WHEN** `holo system btrfs nocow` exits with an error
- **THEN** already-swapped targets stay swapped, holo restarts stopped containers, keeps the `0700` old-copy folder, and names which targets succeeded, which failed, and the old-copy path
