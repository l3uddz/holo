## MODIFIED Requirements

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
