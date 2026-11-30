## ADDED Requirements

### Requirement: Deploy hint

`holo restore` SHALL end with a hint to run `holo docker up` only when it is needed:
- when it wrote any config or stack file, the hint SHALL be to deploy the restored stacks;
- otherwise, when a restored app had no running container to restart, the hint SHALL name those apps.

Otherwise it SHALL print no hint. A dry run or an interrupted restore SHALL print no hint.

#### Scenario: New host

- **WHEN** the user runs `holo restore 20261130T193000Z` on a host without the run's config
- **THEN** holo ends with a hint to run `holo docker up` to deploy the restored stacks

#### Scenario: App restarted

- **GIVEN** the running container `plex` binds `/opt/plex`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo stops and starts `plex` and prints no `holo docker up` hint

#### Scenario: App without a container

- **GIVEN** no container binds `/opt/plex`
- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo ends with a hint to run `holo docker up` to start `plex`

### Requirement: Free space in restore errors

When `data_dir` has too little free space for a restore, the error SHALL give the space needed and the space free in binary units with one decimal, such as `38.2 GiB`.

#### Scenario: Not enough room in binary units

- **GIVEN** `data_dir` has less free space than the apps hold
- **WHEN** the user runs `holo restore latest`
- **THEN** the error gives both sizes in binary units

## MODIFIED Requirements

### Requirement: Restore a run

`holo restore <run> [<address>…]` SHALL accept `latest`, a run name, or a run folder path. By default it SHALL restore config and stacks, then completed apps in name order. `--apps` SHALL restore only completed apps, `--config` only config and stacks, and addresses only the named apps. With no address, any failed app in scope SHALL produce a warning and exit status 1 after the rest restore. holo SHALL never run `up`.

#### Scenario: One app

- **WHEN** the user runs `holo restore latest plex`
- **THEN** holo restores only `/opt/plex` from the newest complete run and leaves the config and every other app alone

#### Scenario: Whole run

- **WHEN** the user runs `holo restore 20261130T193000Z`
- **THEN** holo restores the config and stacks, then every app in that run
