# Spec Delta

## ADDED Requirements

### Requirement: Unaligned sparse extents

When a sparse file reports a non-final non-empty data extent whose length is not a multiple of 512 bytes, holo SHALL fall back to archiving that file as a regular entry so GNU tar, `holo backup verify`, and `holo restore` can read the archive.

#### Scenario: Unaligned sparse extent falls back cleanly

- **GIVEN** a sparse file reports a non-final data extent whose length is not a multiple of 512 bytes
- **WHEN** holo writes the app archive
- **THEN** holo writes the file as a readable regular entry so `holo backup verify` and `holo restore` accept the archive

### Requirement: Crash-safe local run removal

Before deleting archive files from a local backup run folder during retention or `holo backup rm`, holo SHALL unlink `manifest.toml` and sync the run folder so an interrupted deletion cannot leave a damaged run counted as healthy.

#### Scenario: Partial deletion invalidates the run first

- **GIVEN** deletion of an old run fails after `manifest.toml` is removed while archive files remain undeletable
- **WHEN** retention runs again later
- **THEN** the half-deleted run is not counted as healthy and does not push out intact backups

#### Scenario: Interrupted rm leaves no valid manifest

- **GIVEN** `holo backup rm 20261201T030000Z` fails partway through deleting archive files
- **WHEN** the user runs `holo backup ls`
- **THEN** `20261201T030000Z` is no longer listed as a healthy run because `manifest.toml` was removed first

## MODIFIED Requirements

### Requirement: Show backup run details

`holo backup show [RUN]` SHALL read a finished run's manifest (name, path, or `latest`, default `latest`) without taking the backup lock, and print its metadata (including recorded run time independent of folder name), archive rows, errors, warnings, exclusions, and skipped paths on stdout. Stored `holo env` values SHALL be masked in `data_dir`, exclusion patterns and sources, skipped paths, and archive errors in plain-text and JSON output. It SHALL refuse `.partial` runs as incomplete.

#### Scenario: Inspect latest run

- **GIVEN** `backup_dir` contains a finished run with config and app archives
- **WHEN** the user runs `holo backup show`
- **THEN** stdout shows the run's metadata (time, state, host, holo version, `data_dir`, owner, stacks, total size) and each archive's target, status, mode, size, and file count

#### Scenario: Inspect run with failure and exclusions

- **GIVEN** a finished run has an archive with exclusion rules, skipped paths, or a recorded error
- **WHEN** the user runs `holo backup show <run>`
- **THEN** stdout includes the exclusion rules, skipped paths, and error details

#### Scenario: Plain-text show masks stored secrets in paths and sources

- **GIVEN** a stored `holo env` secret value appears in `data_dir`, an exclusion source, or a skipped path of a finished run
- **WHEN** the user runs `holo backup show <run>` without `--json`
- **THEN** the secret value is masked wherever it appears on stdout

#### Scenario: Incomplete run

- **GIVEN** `backup_dir` contains `20261201T030000Z.partial`
- **WHEN** the user runs `holo backup show 20261201T030000Z.partial`
- **THEN** holo fails with an error that the run is incomplete
