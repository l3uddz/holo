## MODIFIED Requirements

### Requirement: Run folder

holo SHALL name a run after its start time in UTC, as `YYYYMMDDTHHMMSSZ`, and write it as `<name>.partial` until the run ends. It SHALL then rename it to its name. Run folders SHALL have mode 0700 and their files mode 0600. holo SHALL delete a run only when asked with `holo backup rm` or as "Local retention" says. `holo backup ls`, `show`, `verify` and `restore` SHALL treat a `.partial` folder as incomplete.

#### Scenario: Interrupted run

- **WHEN** holo is killed while it writes a run
- **THEN** the run folder keeps its `.partial` name, and `holo backup ls` lists it as incomplete

### Requirement: Protected folders inside run folders

For `holo backup create`, `upload`, `download`, and `rm`, holo SHALL refuse a layout where the real path of `data_dir`, the configuration folder or a registered stack is inside a run folder under `backup_dir`, including a `.partial` run. It SHALL name the protected folder, the run folder and `backup_dir`. A protected folder under another child of `backup_dir` is allowed.

#### Scenario: Stack in a run folder

- **GIVEN** `backup_dir` is `/srv/backups` and the registered stack `media` is at `/srv/backups/20000101T000000Z.partial`
- **WHEN** the user runs `holo backup create` or `holo backup rm 20000101T000000Z.partial`
- **THEN** holo refuses the layout, explains that it removes old run folders, tells the user to move the stack or change `backup_dir`, and deletes nothing

## ADDED Requirements

### Requirement: Show backup run details

`holo backup show [RUN]` SHALL read the manifest of a finished backup run (defaulting to `latest`, accepting a run name, run folder path, or `latest`) without taking the backup lock, and SHALL print its metadata, archive rows, and any archive errors, warnings, exclusions, or skipped paths on stdout. It SHALL refuse `.partial` runs as incomplete.

#### Scenario: Inspect latest run

- **GIVEN** `backup_dir` contains a finished run with config and app archives
- **WHEN** the user runs `holo backup show`
- **THEN** stdout shows the run's metadata (time, state, host, holo version, `data_dir`, owner, stacks, total size) and each archive's target, status, mode, size, and file count

#### Scenario: Inspect run with failure and exclusions

- **GIVEN** a finished run has an archive with exclusion rules, skipped paths, or a recorded error
- **WHEN** the user runs `holo backup show <run>`
- **THEN** stdout includes the exclusion rules, skipped paths, and error details

#### Scenario: Incomplete run

- **GIVEN** `backup_dir` contains `20261201T030000Z.partial`
- **WHEN** the user runs `holo backup show 20261201T030000Z.partial`
- **THEN** holo fails with an error that the run is incomplete

### Requirement: Remove a local backup run

`holo backup rm <RUN>` SHALL remove only a local run folder (`YYYYMMDDTHHMMSSZ` or `YYYYMMDDTHHMMSSZ.partial`) from `backup_dir` while holding the backup lock, and SHALL never modify `backup_remote`. It SHALL refuse `latest`, paths outside `backup_dir`, symbolic links, non-directories, missing runs, and layouts where a protected folder lies inside a run folder.

#### Scenario: Remove a finished local run

- **GIVEN** `backup_dir` contains `20261201T030000Z`
- **WHEN** the user runs `holo backup rm 20261201T030000Z`
- **THEN** holo removes `backup_dir/20261201T030000Z` and logs that it removed the local run

#### Scenario: Remove a partial local run

- **GIVEN** `backup_dir` contains `20261201T030000Z.partial`
- **WHEN** the user runs `holo backup rm 20261201T030000Z.partial`
- **THEN** holo removes `backup_dir/20261201T030000Z.partial`

#### Scenario: Refuse latest or path traversal

- **WHEN** the user runs `holo backup rm latest` or `holo backup rm ../other`
- **THEN** holo fails without taking the lock or deleting anything

#### Scenario: Refuse a symbolic link

- **GIVEN** `backup_dir/20261201T030000Z` is a symbolic link to another directory
- **WHEN** the user runs `holo backup rm 20261201T030000Z`
- **THEN** holo fails without removing the link or its target
