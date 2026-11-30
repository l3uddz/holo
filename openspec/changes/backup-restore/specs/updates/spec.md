## ADDED Requirements

### Requirement: No update during a backup

`holo update` SHALL take the same exclusive lock as `holo backup create` and `holo restore` for as long as it runs, and fail at once, changing nothing, when a backup or restore holds it. `holo update --check` SHALL not take the lock.

#### Scenario: Backup running

- **GIVEN** a backup is running
- **WHEN** the user runs `holo update`
- **THEN** holo fails, says that a backup or restore is running, and installs nothing

#### Scenario: Check during a backup

- **GIVEN** a backup is running
- **WHEN** the user runs `holo update --check`
- **THEN** holo checks for releases as usual
