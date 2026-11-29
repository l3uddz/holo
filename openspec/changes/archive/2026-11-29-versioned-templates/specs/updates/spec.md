## MODIFIED Requirements

### Requirement: Update holo and its plugins

`holo update` SHALL check holo's own repository, `l3uddz/holo`, first, then each managed plugin in name order, then the managed template files. For each one whose latest release is newer than the installed version, it SHALL download, check, and install that release, and log an `info` line with the name and both versions. For each one that is current, or newer than the latest release, it SHALL log that it is up to date. It SHALL exit with 0 when every check and install succeeded.

#### Scenario: Newer release of holo

- **GIVEN** holo 0.1.0 is installed and the latest release of `l3uddz/holo` is `v0.1.1`
- **WHEN** the user runs `holo update`
- **THEN** holo replaces its own binary with the one from `v0.1.1`, logs that holo was updated from 0.1.0 to 0.1.1, and finishes with the new binary

#### Scenario: Everything current

- **GIVEN** holo and every managed plugin match their latest releases, and every managed template file is at its current version
- **WHEN** the user runs `holo update`
- **THEN** holo changes no file, logs that each one is up to date, and exits with 0

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for holo, for each managed plugin, and then for each managed template file, in aligned columns. A holo or plugin line is the name, the installed version, and then `-> <latest>`, `up to date`, or `invalid tag <tag>`; a broken plugin's line SHALL be its name and `broken`, and a plugin whose check failed SHALL end in `failed`. It SHALL download no archive and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin or managed template file exists
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is the line `holo  0.1.0  -> 0.1.1`, and no file changes

## ADDED Requirements

### Requirement: Update managed template files

After the plugins, `holo update` SHALL check each service of each registered stack whose `compose.yml` is managed. When the recorded version is older than the template's in this holo and the body matches its checksum, it SHALL rewrite the file for the recorded service name, log the change, and say to run `holo docker up --stack <stack>`. It SHALL run no `docker` command, and never change `compose.local.yml`, `.disabled`, or an unmanaged file.

#### Scenario: Older template version

- **GIVEN** a stack registered as `main` whose `core/dockflare/compose.yml` is a managed Dockflare file at version 0, unchanged since holo wrote it, next to a `compose.local.yml`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites it at the current version, leaves `compose.local.yml` unchanged, says to run `holo docker up --stack main`, and exits with 0

#### Scenario: File without a header

- **GIVEN** a registered stack whose `core/dockflare/compose.yml` has no `# holo-template:` first line
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged and prints no row for it in `--check`

### Requirement: Hand-edited template files

When a managed file is older and its body doesn't match the checksum, `holo update` SHALL leave it unchanged and log an error that says to move the changes to `compose.local.yml`, or to run `holo update --force`, which rewrites it. An equal or newer version SHALL never be rewritten. A malformed header, a managed file behind a link, or a `compose.yml` that isn't a regular file SHALL be an error, even with `--force`. holo SHALL continue, and exit with 1.

#### Scenario: Edited file

- **GIVEN** a managed file at an older version, edited by hand, and another managed file at an older version, unedited
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the edited file unchanged, logs an error that names it and `compose.local.yml`, rewrites the other one, and exits with 1

#### Scenario: Forced update

- **GIVEN** the same edited file
- **WHEN** the user runs `holo update --force`
- **THEN** holo rewrites it at the current version

### Requirement: Check template files

In `holo update --check`, a managed file's line SHALL be `<stack>:<group>/<name>`, `<template> <version>`, and then `-> <version>`, `up to date`, `edited`, or `unknown template`. A file that failed its check SHALL be `<stack>:<group>/<name>  failed`, with no value from its header. `--check` SHALL exit with 1 only for a failed line, and SHALL refuse `--force` as a usage error.

#### Scenario: Edited file in a check

- **GIVEN** a stack registered as `main` with a managed Dockflare file at version 0 with hand edits
- **WHEN** the user runs `holo update --check`
- **THEN** stdout ends with the line `main:core/dockflare  dockflare 0  edited`, in aligned columns, no file changes, and holo exits with 0

### Requirement: Finish with the new binary

After `holo update` replaces holo's own binary, it SHALL replace its process with the new binary, run with the same arguments and `HOLO_UPDATE_HANDOFF=<installed version>`. A holo started with that variable SHALL skip holo's own release check when its version matches, and otherwise fail with an error that the release's binary reports another version. When starting the new binary fails, holo SHALL fail and ask to run `holo update` again.

#### Scenario: Self-update hands off

- **GIVEN** a newer release of holo, `v99.0.0`
- **WHEN** the user runs `holo -v update --force`
- **THEN** holo installs it and runs the new binary as `holo -v update --force` with `HOLO_UPDATE_HANDOFF=99.0.0`, whose exit code becomes holo's

#### Scenario: Resumed update

- **GIVEN** `HOLO_UPDATE_HANDOFF` holds the running holo's version, and a managed template file at an older version
- **WHEN** holo runs `holo update`
- **THEN** it sends no request for holo's release, and rewrites the template file

#### Scenario: Release with a wrong version

- **GIVEN** `HOLO_UPDATE_HANDOFF=99.0.0`, and a running holo of another version
- **WHEN** holo runs `holo update`
- **THEN** it fails with an error that the release's binary reports another version, and changes nothing
