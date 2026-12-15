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

### Requirement: Continue after a failed plugin

When checking or installing one plugin fails, `holo update` SHALL log an error that names the plugin, continue with the next one, and exit with 1 at the end. A failure for holo itself, or a rate limit in the holo or plugin step, SHALL stop the command.

#### Scenario: One plugin's repository is missing

- **GIVEN** the managed plugins `alpha` and `beta`, and the repository of `alpha` returns 404
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error for `alpha`, still updates `beta`, and exits with 1

### Requirement: Check template files

In `holo update --check`, the line of a file from a built-in template SHALL be `<stack>/<name>`, `<template> <version>`, and then `-> <version>`, `up to date`, `edited`, or `unknown template`. Any managed file that failed its check SHALL be `<stack>/<name>  failed`, with no value from its header, and a stack that holo couldn't scan SHALL be `<stack>  failed`. `--check` SHALL exit with 1 for a failed line, and SHALL refuse `--force` as a usage error.

#### Scenario: Edited file in a check

- **GIVEN** a stack registered as `main` with a managed Dockflare file at version 0 with hand edits
- **WHEN** the user runs `holo update --check`
- **THEN** stdout ends with the line `main/dockflare  dockflare 0  edited`, in aligned columns, no file changes, and holo exits with 0

#### Scenario: Check when holo's release cannot be read

- **GIVEN** the GitHub API cannot be reached
- **WHEN** the user runs `holo update --check`
- **THEN** holo prints the error, prints no table, and exits with 1

### Requirement: Rate limit

When GitHub answers 429, or 403 with `x-ratelimit-remaining: 0`, a `retry-after` header or a rate-limit message, holo SHALL stop sending requests and report an error that the rate limit is reached and when to try again, by default in a minute. Without a token, the error SHALL suggest setting `GITHUB_TOKEN` for the higher limit.

#### Scenario: Anonymous limit used up

- **GIVEN** no token is available, and the API answers 403 with `x-ratelimit-remaining: 0`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error about the rate limit and its reset time that suggests setting `GITHUB_TOKEN`, and checks no plugin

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

### Requirement: Answers during an update

`holo update` SHALL render a template with the answers in the file, and ask nothing. An answer stays when the template still has the question and the answer is valid. holo SHALL drop the answer of a question that is gone or that `when` now leaves out. A new question is one that applies and has no answer in the file. For it, holo SHALL use the default, and log the question and that answer when it rewrites the file.

#### Scenario: New question with a default

- **GIVEN** `media/plex` has the answers `plexpass` and `lan`, and release `v1.5.0` adds the question `gpu` with the default no
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites the file with `plexpass`, `lan` and no GPU, and logs that `gpu` uses its default and that `holo docker configure media/plex` changes it

### Requirement: Update that needs an answer

When a newer template has a new question without a default, no longer takes a stored answer, or has a new question while a stored one is gone, `holo update` SHALL leave the file unchanged, log an error that names `holo docker configure <stack>/<name>`, continue, and exit with 1. In `--check`, its row SHALL end in `needs answers`, without a failure. `--force` SHALL not change this.

#### Scenario: Choice that is gone

- **GIVEN** `media/plex` has the answer `beta` to `image`, and release `v1.5.0` no longer offers `beta`
- **WHEN** the user runs `holo update`
- **THEN** holo does not use another image, leaves the file unchanged, names `image` and `holo docker configure media/plex` in an error, and exits with 1

#### Scenario: Renamed question

- **GIVEN** `media/plex` has the answer `caddy` to `expose`, and release `v1.5.0` has the question `access` with the default `lan` in place of `expose`
- **WHEN** the user runs `holo update`
- **THEN** holo does not switch the service to `lan`, leaves the file unchanged, names `holo docker configure media/plex` in an error, and exits with 1

### Requirement: Damaged answers in an update

When holo cannot read the line `# holo-answers:` of a file, `holo update` SHALL treat the file as edited when a newer release exists, but not rewrite it with `--force`. Its error SHALL name `holo docker configure --force <stack>/<name>`.

#### Scenario: Update with force

- **GIVEN** the user broke the line `# holo-answers:` of `media/plex` by hand, and a newer release exists
- **WHEN** the user runs `holo update --force`
- **THEN** holo leaves the file unchanged, logs that error, and exits with 1

### Requirement: Variables during an update

A `variable` question SHALL never need an answer in `holo update` or `--check`. When holo rewrites a file and a variable of a question that applies is not set, it SHALL log a note that names `holo env set <name>`.

#### Scenario: Variable that is set

- **GIVEN** `plex` has the `variable` question `MEDIA_DIR`, `holo env` stores it, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites the file, and exits with 0

### Requirement: Template that fails with the user's answers

When a newer template cannot be filled in with the answers of a file, or the result breaks a rule for the file, `holo update` SHALL treat the template as invalid for that file: log a warning with the reason, leave the file unchanged, show `unknown template` in `--check`, and not change the exit code.

#### Scenario: Mistake in one branch

- **GIVEN** `media/plex` has the answer `caddy`, and the `plex` of release `v1.5.0` uses a name without an answer for `caddy`
- **WHEN** the user runs `holo update`
- **THEN** holo warns with the template, the repository and the line, leaves the file unchanged, and exits with 0

### Requirement: Only listed repositories during an update

`holo update` SHALL read only repositories that a managed file records and that are in `template_repos`, each at most once per run. It SHALL compare their names without regard to ASCII case. For a file whose repository is not in the list, it SHALL send no request, log a warning that says how to add the repository, leave the file alone, and not change the exit code.

#### Scenario: Repository removed from the list

- **GIVEN** `apps/notes` comes from `example/templates`, which is no longer in `template_repos`
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to `example/templates`, warns that it does not update `apps/notes`, and exits with 0

#### Scenario: No file from a repository

- **GIVEN** no managed file records a repository
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to any template repository

### Requirement: Template repository problems during an update

When holo cannot read a repository, `holo update` SHALL log one error, count each of its files as failed, continue, and exit with 1. When the repository has no valid template of that name any more, or its latest tag is not `vMAJOR.MINOR.PATCH`, holo SHALL log a warning, leave the file alone, and not change the exit code.

#### Scenario: Unreachable repository

- **GIVEN** `media/plex` comes from `l3uddz/holo-templates`, for which the API answers 404, and `infra/caddy` is at an older built-in version
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error that names `l3uddz/holo-templates`, rewrites `infra/caddy`, and exits with 1

#### Scenario: Template removed from the repository

- **GIVEN** `media/plex` comes from release 1.4.0, and release `v2.0.0` has no `plex`
- **WHEN** the user runs `holo update`
- **THEN** holo warns that the repository no longer has the template `plex`, leaves the file unchanged, and exits with 0

### Requirement: Rate limit in the template step

After a rate limit in the template step, `holo update` SHALL send no more requests, log that error once, and fail the remaining files from repositories. It SHALL still check the files from built-in templates, finish the command, and exit with 1.

#### Scenario: Rate limit in a check

- **GIVEN** `media/plex` comes from `l3uddz/holo-templates`, for which the API answers 429, and `infra/caddy` is up to date
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the rows `infra/caddy  caddy <version>  up to date` and `media/plex  failed`, stderr has one error about the rate limit, and holo exits with 1

### Requirement: Check template files from repositories

In `holo update --check`, a file from a repository SHALL have a line in the form of the other template files, with releases as versions: `<stack>/<name>`, `<template> <release>`, and then `-> <release>`, `up to date`, `edited`, `unknown template`, `needs answers`, `repository not listed`, or `invalid tag <tag>`. A template that is missing or invalid in the newer release is an `unknown template`. holo may download the template archive of a repository that has a newer release, to compare the text.

#### Scenario: File from a repository in a check

- **GIVEN** `media/plex` comes from release 1.4.0 of `l3uddz/holo-templates`, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the line `media/plex  plex 1.4.0  -> 1.5.0`, in aligned columns, no file changes, and holo exits with 0
