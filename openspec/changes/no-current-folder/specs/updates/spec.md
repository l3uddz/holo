# Spec Delta

## MODIFIED Requirements

### Requirement: Update managed template files

After the plugins, `holo update` SHALL check each service of each registered stack whose `compose.yml` is managed. When the recorded version is older than the template's in this holo and the body matches its checksum, it SHALL rewrite the file for the recorded service name, log the change, and say to run `holo docker up <stack>`. It SHALL run no `docker` command, and never change `compose.local.yml`, `.disabled`, or an unmanaged file.

#### Scenario: Older template version

- **GIVEN** a stack registered as `main` whose `core/dockflare/compose.yml` is a managed Dockflare file at version 0, unchanged since holo wrote it, next to a `compose.local.yml`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites it at the current version, leaves `compose.local.yml` unchanged, says to run `holo docker up main`, and exits with 0

#### Scenario: File without a header

- **GIVEN** a registered stack whose `core/dockflare/compose.yml` has no `# holo-template:` first line
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged and prints no row for it in `--check`

### Requirement: Check template files

In `holo update --check`, a managed file's line SHALL be `<stack>/<group>/<name>`, `<template> <version>`, and then `-> <version>`, `up to date`, `edited`, or `unknown template`. A file that failed its check SHALL be `<stack>/<group>/<name>  failed`, with no value from its header, and a stack that holo couldn't scan SHALL be `<stack>  failed`. `--check` SHALL exit with 1 only for a failed line, and SHALL refuse `--force` as a usage error.

#### Scenario: Edited file in a check

- **GIVEN** a stack registered as `main` with a managed Dockflare file at version 0 with hand edits
- **WHEN** the user runs `holo update --check`
- **THEN** stdout ends with the line `main/core/dockflare  dockflare 0  edited`, in aligned columns, no file changes, and holo exits with 0
