## MODIFIED Requirements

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
