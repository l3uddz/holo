# Spec Delta

## ADDED Requirements

### Requirement: Backup signal handler restoration

After a backup or restore command exits its signal scope, holo SHALL restore default handling for every signal it registered.

#### Scenario: Default handlers restored after backup scope

- **GIVEN** `holo backup create` finishes or fails normally
- **WHEN** the process leaves the backup signal scope
- **THEN** signals registered for the backup return to their default handling

## MODIFIED Requirements

### Requirement: Containers come back

holo SHALL journal planned stops in `backup-stopped` beside config and restart them after failure or caught SIGINT/SIGTERM/SIGHUP (keeping inherited ignores), reporting other errors before exit 130; a second signal (except repeated SIGHUP) exits at once, keeping the journal with a rerun hint. Before planning backup or restore, it SHALL try each ID, skip missing ones, warn and keep only failed IDs, ask to fix Docker errors and rerun, and remove it on full recovery. Dry runs leave it alone.

#### Scenario: Ctrl-C during a stop

- **GIVEN** holo stopped `plex` to back it up
- **WHEN** the user presses Ctrl-C
- **THEN** holo stops its helper, starts `plex`, keeps the run as `.partial`, and exits with 130

#### Scenario: Second signal escalates a stuck cleanup

- **GIVEN** a backup or restore received a first SIGINT while stopping or restarting containers and cleanup is still waiting on Docker
- **WHEN** a second SIGINT arrives
- **THEN** holo force-stops active helpers, keeps `backup-stopped`, prints a hint to rerun `holo backup create` or `holo restore` to restart stopped containers, and exits immediately with 130

#### Scenario: Inherited SIGHUP ignore is preserved

- **GIVEN** `holo backup create` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` arrives during the backup
- **THEN** holo ignores `SIGHUP` and completes the backup normally

#### Scenario: Killed during a stop

- **GIVEN** holo was killed after it stopped `plex`, so `backup-stopped` lists `plex`
- **WHEN** the user next runs `holo backup create` or `holo restore`
- **THEN** holo first starts `plex` with a note
