## ADDED Requirements

### Requirement: Update managed template files

After the plugins, `holo update` SHALL check each service of each registered stack, in name and deploy order, whose `compose.yml` starts with `# holo-template:`. When the recorded version is older than the template's in this holo and the checksum matches, it SHALL rewrite the file from the template for the recorded service name, log the change, and say to run `holo docker up`. It SHALL leave a file without the header alone.

#### Scenario: Older template version

- **GIVEN** a registered stack whose `core/dockflare/compose.yml` is a managed Dockflare file at an older version, unchanged since holo wrote it
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites it at the current version, logs that, says to run `holo docker up`, and exits with 0

#### Scenario: File without a header

- **GIVEN** a registered stack whose `core/dockflare/compose.yml` has no `# holo-template:` line
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged

### Requirement: Hand-edited template files

When a managed file's checksum doesn't match, `holo update` SHALL leave it unchanged and log an error for that service. The error SHALL say to move the changes to `compose.local.yml`, or to run `holo update --force` to drop them. holo SHALL continue with the other services, and exit with 1. With `--force`, it SHALL rewrite the file. A header that doesn't parse SHALL also be an error for that service.

#### Scenario: Edited file

- **GIVEN** a managed file at an older version, edited by hand
- **WHEN** the user runs `holo update`
- **THEN** holo leaves it unchanged, logs an error that names it and `compose.local.yml`, updates the other services, and exits with 1

#### Scenario: Forced update

- **GIVEN** the same edited file
- **WHEN** the user runs `holo update --force`
- **THEN** holo rewrites it at the current version

### Requirement: Check template files

`holo update --check` SHALL print a row for each managed file after the plugin rows: `<stack>:<group>/<name>`, `<template> <version>`, and then `-> <version>`, `up to date`, `edited`, `unknown template` or `failed`. It SHALL change no file.

#### Scenario: Edited file in a check

- **GIVEN** a managed file at version 1 with hand edits, and a holo whose template is at version 2
- **WHEN** the user runs `holo update --check` in a stack registered as `main`
- **THEN** stdout has the row `main:core/dockflare  dockflare 1  edited`, in aligned columns, and no file changes

### Requirement: Finish with the new binary

After `holo update` replaces holo's own binary, it SHALL run the new binary with the same arguments and `HOLO_UPDATE_HANDOFF=1`, and exit with its exit code, so the new holo updates the plugins and templates. When `HOLO_UPDATE_HANDOFF` is set and holo would replace itself again, it SHALL fail with an error that the release's binary reports an older version than its tag.

#### Scenario: Self-update hands off

- **GIVEN** a newer release of holo
- **WHEN** the user runs `holo update`
- **THEN** holo installs it, then runs the new binary as `holo update` with `HOLO_UPDATE_HANDOFF=1`, and exits with the new binary's exit code

#### Scenario: Release with a wrong version

- **GIVEN** `HOLO_UPDATE_HANDOFF=1`, and a release newer than the running holo
- **WHEN** holo runs `holo update`
- **THEN** it fails with an error that the release's binary reports an older version than its tag, and installs nothing
