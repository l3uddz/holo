## ADDED Requirements

### Requirement: List local and remote runs together

`holo backup ls --all` SHALL print one line per run of this host on stdout, newest first, for `backup_dir` and the backup remote together. A local `<run>.partial` folder and a remote folder `<run>` SHALL share one line. A line with a local copy SHALL give the local name, the place, and the fields of `holo backup ls`. A run only on the remote SHALL give its name, `remote`, `uploaded` or `incomplete`, `-`, the size of its files, and `-`. The total line SHALL follow as in `holo backup ls`.

#### Scenario: Runs in both places

- **GIVEN** run `20261203T030000Z` only in `backup_dir`, run `20261202T030000Z` in `backup_dir` and uploaded, and run `20261201T030000Z` only uploaded
- **WHEN** the user runs `holo backup ls --all`
- **THEN** stdout lists the three runs once each, marked `local`, `local+remote` and `remote`, and ends with `total  3 runs  <size>`

### Requirement: Place of a run in the combined list

The place SHALL be `local` when the remote has no folder for the run, `local+remote` when the remote copy is uploaded, and `local+remote(incomplete)` when the remote folder has no `manifest.toml`.

#### Scenario: Upload not finished

- **GIVEN** a complete local run whose remote folder has no `manifest.toml`
- **WHEN** the user runs `holo backup ls --all`
- **THEN** its line shows `local+remote(incomplete)` and `complete`

### Requirement: Combined list limits

holo SHALL warn about an unreadable local run and leave its local copy out of `holo backup ls --all`. If the remote cannot be listed, holo SHALL warn, print nothing on stdout and exit with 1. `--all` SHALL not be used with `--remote` or `--host`.

#### Scenario: Remote cannot be listed

- **GIVEN** rclone fails to list the backup remote
- **WHEN** the user runs `holo backup ls --all`
- **THEN** holo warns that it cannot list the backup remote, prints nothing on stdout, and exits with 1

## MODIFIED Requirements

### Requirement: Remote commands take the backup lock

`holo backup upload` and `holo backup download` SHALL take the backup lock as `holo backup create` does, and fail at once when another command holds it. `holo backup ls --remote` and `holo backup ls --all` SHALL not take it.

#### Scenario: Upload during a backup

- **GIVEN** `holo backup create` is running
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and reports that the backup lock is held
