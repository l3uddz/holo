# Spec Delta: restore

## ADDED Requirements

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
