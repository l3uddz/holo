## MODIFIED Requirements

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for holo, for each managed plugin, and then for each managed template file, in aligned columns. A holo or plugin line is the name, the installed version, and then `-> <latest>`, `up to date`, or `invalid tag <tag>`; a broken plugin's line SHALL be its name and `broken`, and a plugin whose check failed SHALL end in `failed`. It SHALL download no holo or plugin archive, and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin or managed template file exists
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is the line `holo  0.1.0  -> 0.1.1`, stderr includes the single note `· no plugins are installed`, and no file changes

### Requirement: Update managed template files

After the plugins, `holo update` SHALL check each service of each registered stack whose `compose.yml` comes from a built-in template. When the recorded version is older than the template's in this holo and the body matches its checksum, it SHALL rewrite the file for the recorded service name, log the change, and say to run `holo docker up <stack>`. It SHALL run no `docker` command, and never change `compose.local.yml`, `.disabled`, or an unmanaged file.

#### Scenario: Older template version

- **GIVEN** a stack registered as `main` whose `dockflare/compose.yml` is a managed Dockflare file at version 0, unchanged since holo wrote it, next to a `compose.local.yml`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites it at the current version, leaves `compose.local.yml` unchanged, says to run `holo docker up main`, and exits with 0

#### Scenario: File without a header

- **GIVEN** a registered stack whose `dockflare/compose.yml` has no `# holo-template:` first line
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged and prints no row for it in `--check`

## ADDED Requirements

### Requirement: Update template files from repositories

In the template step, `holo update` SHALL also check each managed file that records a repository in `template_repos`. When that repository's latest release is newer than the recorded one, holo SHALL download it and render the template for the recorded service name. When the result differs from the text holo last wrote, holo SHALL rewrite the file, log the change, and say to run `holo docker up <stack>`. Otherwise it SHALL leave the file unchanged and report it as up to date.

#### Scenario: Changed template

- **GIVEN** `media/plex` comes from release 1.4.0 of `l3uddz/holo-templates`, unedited, next to a `compose.local.yml`, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites `plex/compose.yml` with `version=1.5.0`, leaves `compose.local.yml` unchanged, says to run `holo docker up media`, and runs no `docker` command

#### Scenario: Release that changes another template

- **GIVEN** the same file, and release `v1.5.0` changes only the template `notes`
- **WHEN** the user runs `holo update`
- **THEN** holo leaves `plex/compose.yml` unchanged, with `version=1.4.0` in its header, and logs that it is up to date

#### Scenario: Older release

- **GIVEN** the latest release of the repository is `v1.3.0`
- **WHEN** the user runs `holo update`
- **THEN** holo downloads no archive, leaves the file unchanged, and logs that it is up to date

### Requirement: Edited files from repositories

The rules for safe rewrites, hand-edited files and `--force` SHALL apply to a file from a repository as they do to one from a built-in template. An edited file counts as older only when a newer release changes the template's text.

#### Scenario: Edited file, changed template

- **GIVEN** `media/plex` from release 1.4.0 was edited by hand, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged, logs the error of a hand-edited template file, and exits with 1

#### Scenario: Edited file, same template

- **GIVEN** the same edited file, and release `v1.5.0` does not change the text of `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged, logs that it is up to date, and exits with 0

### Requirement: Only listed repositories during an update

`holo update` SHALL read only repositories that a managed file records and that are in `template_repos`, each at most once per run. For a file whose repository is not in the list, it SHALL send no request, log a warning that says how to add the repository, leave the file alone, and not change the exit code.

#### Scenario: Repository removed from the list

- **GIVEN** `apps/notes` comes from `example/templates`, which is no longer in `template_repos`
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to `example/templates`, warns that it does not update `apps/notes`, and exits with 0

#### Scenario: No file from a repository

- **GIVEN** no managed file records a repository
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to any template repository

### Requirement: Template repository problems during an update

When holo cannot read a repository, `holo update` SHALL log one error, count each of its files as failed, continue, and exit with 1. After a rate limit in the template step, it SHALL send no more requests and fail the remaining files from repositories, but still check the files from built-in templates. When the repository has no valid template of that name any more, or its latest tag is not `vMAJOR.MINOR.PATCH`, holo SHALL log a warning, leave the file alone, and not change the exit code.

#### Scenario: Unreachable repository

- **GIVEN** `media/plex` comes from `l3uddz/holo-templates`, for which the API answers 404, and `infra/caddy` is at an older built-in version
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error that names `l3uddz/holo-templates`, rewrites `infra/caddy`, and exits with 1

#### Scenario: Template removed from the repository

- **GIVEN** `media/plex` comes from release 1.4.0, and release `v2.0.0` has no `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo warns that the repository no longer has the template `plex`, leaves the file unchanged, and exits with 0

### Requirement: Check template files from repositories

In `holo update --check`, a file from a repository SHALL have a line in the form of the other template files, with releases as versions: `<stack>/<name>`, `<template> <release>`, and then `-> <release>`, `up to date`, `edited`, `unknown template`, `repository not listed`, or `invalid tag <tag>`. holo may download the template archive of a repository that has a newer release, to compare the text.

#### Scenario: File from a repository in a check

- **GIVEN** `media/plex` comes from release 1.4.0 of `l3uddz/holo-templates`, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the line `media/plex  plex 1.4.0  -> 1.5.0`, in aligned columns, no file changes, and holo exits with 0
