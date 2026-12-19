# Spec Delta

## ADDED Requirements

### Requirement: Exact container identifier matching

When matching container references (such as `network_mode: container:<id-or-name>`) during stop-per-app dependency planning, holo SHALL match exact full container IDs and exact container names across all containers before falling back to a unique hex ID prefix.

#### Scenario: Container named with hex characters matches exact name before hex ID prefix

- **GIVEN** one container has name `db` and another container has ID `db9911223344`
- **WHEN** a dependent container uses `network_mode: container:db`
- **THEN** holo resolves the provider to the container named `db` rather than failing as ambiguous

### Requirement: Live extended attribute races

When an extended attribute of a live file grows between its size check and read, holo SHALL retry with a larger buffer up to a bounded number of attempts. When an extended attribute vanishes before its value is read, holo SHALL skip it with a warning rather than failing the archive.

#### Scenario: Vanished extended attribute during archive

- **GIVEN** an extended attribute listed on a file disappears before its value is read
- **WHEN** holo archives the app
- **THEN** holo warns and skips that extended attribute while completing the app archive

## MODIFIED Requirements

### Requirement: Reading the stacks

holo SHALL resolve each registered stack with `docker compose [-f compose.yml] -f .compose.auto.view.<pid>.<n>.yml --profile * config --format json`. The view file matches the auto file from `holo docker config`. On failure, holo SHALL retry without `--profile *`. It SHALL log the steps at debug level only. If the stack does not resolve, holo SHALL warn with the stack and error, use only `backup.toml` rules, and record that its labels were unread in the manifest.

#### Scenario: Stack that doesn't resolve

- **GIVEN** the stack `media` fails `docker compose config`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names `media`, still backs up its apps, and exits with 0 when they were written

### Requirement: Backups leave generated files alone

A backup and its dry run SHALL change none of a stack's generated files. holo SHALL remove the temporary `.compose.auto.view.<pid>.<n>.yml` file once Compose has read it.

#### Scenario: Generated files stay as they are

- **GIVEN** a registered stack whose `.compose.auto.yml` was written by an earlier `holo docker up`
- **WHEN** the user runs `holo backup create` or `holo backup create --dry-run`
- **THEN** that file keeps its bytes and modification time, and no `.compose.auto.view.<pid>.<n>.yml` remains

### Requirement: Failed apps

When one app fails, holo SHALL delete its partial archive, go on with the others, record the app as failed with its error in the manifest, finish the run under its final name, and exit with 1, naming each failed app. When the disk of `backup_dir` is full, holo SHALL end the run at once, clean up, keep the folder `.partial`, and exit with 1. Workers aborted because another worker hit disk-full SHALL NOT be recorded as failed apps.

#### Scenario: One app fails

- **GIVEN** the archive of `plex` fails
- **WHEN** the user runs `holo backup create`
- **THEN** the other apps are written, the manifest marks `plex` as failed, and holo exits with 1

#### Scenario: Disk full in parallel archiving does not record aborted siblings as failed

- **GIVEN** parallel archiving is active and one worker encounters disk full (`ENOSPC`) while sibling workers are signalled to abort
- **WHEN** the run cleans up and exits
- **THEN** sibling workers aborted by the `ENOSPC` signal are not recorded as independent app failures, and the run reports disk full cleanly
