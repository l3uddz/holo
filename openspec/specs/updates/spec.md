# updates Specification

## Purpose

Define how `holo update` finds, checks, and installs new releases of holo itself and of managed plugins from GitHub, and then rewrites managed template files whose template changed, so a host stays current without manual downloads, and holo's own requests never send the token anywhere but the GitHub API.

## Requirements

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

#### Scenario: No managed plugins in an update

- **GIVEN** the managed plugins directory is missing or empty
- **WHEN** `holo update` reaches the plugin step, with or without `--check`, including after a self-update
- **THEN** holo logs `· no plugins are installed` once on stderr, after the holo step and before the template step

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for holo, for each managed plugin, and then for each managed template file, in aligned columns. A holo or plugin line is the name, the installed version, and then `-> <latest>`, `up to date`, or `invalid tag <tag>`; a broken plugin's line SHALL be its name and `broken`, and a plugin whose check failed SHALL end in `failed`. It SHALL download no holo or plugin archive, and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin or managed template file exists
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is the line `holo  0.1.0  -> 0.1.1`, stderr includes the single note `· no plugins are installed`, and no file changes

### Requirement: Each status once in a check

With `--check`, holo SHALL show each status once: in the table on stdout. It SHALL log the "up to date" status of holo, a plugin or a template file only as a debug line, and SHALL keep warnings, errors and the note `no plugins are installed` on stderr. Without `--check`, holo SHALL log each "up to date" note as before.

#### Scenario: Everything current in a check

- **GIVEN** holo is current and no plugin is installed
- **WHEN** the user runs `holo update --check`
- **THEN** stdout shows `holo  <version>  up to date` and stderr is only `· no plugins are installed`

### Requirement: Continue after a failed plugin

When checking or installing one plugin fails, `holo update` SHALL log an error that names the plugin, continue with the next one, and exit with 1 at the end. A failure for holo itself, or a rate limit in the holo or plugin step, SHALL stop the command.

#### Scenario: One plugin's repository is missing

- **GIVEN** the managed plugins `alpha` and `beta`, and the repository of `alpha` returns 404
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error for `alpha`, still updates `beta`, and exits with 1

### Requirement: Release format

holo SHALL read a repository's latest release from `GET /repos/<owner>/<repo>/releases/latest`. It SHALL download the assets `<binary>-x86_64-unknown-linux-musl.tar.gz` and `SHA256SUMS`, where `<binary>` is `holo` or `holo-<name>`. A missing asset SHALL be an error that names it. A build of holo that is not for x86_64 Linux SHALL refuse to install, with an error that names the release target `x86_64-unknown-linux-musl`. Any x86_64 Linux build SHALL install that asset.

#### Scenario: Missing asset

- **GIVEN** the latest release of a plugin's repository has no `SHA256SUMS`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that plugin with an error that names `SHA256SUMS`, and installs nothing for it

### Requirement: Checksum and archive

holo SHALL compare the SHA-256 of the archive with its line in `SHA256SUMS`, and install nothing on a mismatch or with no line. The archive SHALL hold exactly one non-empty regular file `<binary>` at its top level; holo SHALL take only that file and write no other path. It SHALL read the archive to its end, so a damaged gzip stream fails, and refuse an archive, an inflated archive, a `SHA256SUMS` or a binary above a fixed size limit.

#### Scenario: Wrong checksum

- **GIVEN** the archive's SHA-256 differs from its line in `SHA256SUMS`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that the checksum of the archive does not match, and the installed binary is unchanged

#### Scenario: Archive without the binary

- **GIVEN** the archive holds no top-level `holo`, only `../holo` or a link named `holo`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that the archive has no `holo`, and writes no file

### Requirement: Atomic install

holo SHALL write a new binary to a new temporary file in the target's directory, with mode 0755, and then rename it over the target, so the target is always the old or the new file. holo's own target is the file it runs from. When that file, or a plugin's directory, was replaced or removed since holo read it, holo SHALL write nothing there, fail for it, and ask to run `holo update` again. When the directory is not writable, holo SHALL fail with an error that names it.

#### Scenario: Access to a plugin folder changes

- **GIVEN** holo has listed the installed plugins and then loses permission to enter their parent folder
- **WHEN** holo checks the installation of `beta`
- **THEN** holo reports the path and the permission error and leaves `beta` unchanged

#### Scenario: Plugin directory replaced outside holo during the download

- **GIVEN** another program replaces the directory of `beta` while `holo update` downloads its new release
- **WHEN** the download ends
- **THEN** holo fails for `beta` with an error that it was replaced, and leaves the new installation unchanged

#### Scenario: Directory not writable

- **GIVEN** holo runs from a directory that the user cannot write to
- **WHEN** the user runs `holo update` and a newer release exists
- **THEN** holo fails with an error that names the directory, and leaves the binary and no temporary file behind

#### Scenario: A plugin directory changes during another download

- **GIVEN** holo has read the installed plugins `alpha` and `beta`
- **AND** another program replaces the directory of `beta` with a plugin from another repository while `alpha` downloads
- **WHEN** `holo update` tries to install an update for the original `beta`
- **THEN** holo reports the replacement, asks the user to retry, leaves both replacement files intact and exits with 1

### Requirement: Versions

A release tag SHALL be `v` followed by `MAJOR.MINOR.PATCH`, each a decimal number, compared by number. holo SHALL install a release only when its version is greater than the installed version. For any other tag, `holo update` SHALL log a warning that it skips the tag, and continue.

#### Scenario: Tag in another form

- **GIVEN** the latest release of `l3uddz/holo` is tagged `release-7`
- **WHEN** the user runs `holo update`
- **THEN** holo installs nothing for holo, logs a warning that it skips the tag `release-7`, and exits with 0

### Requirement: GitHub token

holo SHALL take the token from `GITHUB_TOKEN`, then `GH_TOKEN`, in its environment when non-empty, else from `GITHUB_TOKEN` stored with `holo env`, and send it as a bearer token. Without one, it SHALL send no `Authorization` header. A 401, 403 or 404 SHALL fail with an error that names the status and the repository: without a token, with a hint to set `GITHUB_TOKEN`; with one, with a hint that the token may be expired or unable to read it.

#### Scenario: Private repository without a token

- **GIVEN** no token is available, and the API answers 404 for `l3uddz/holo`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that names the repository and says to set `GITHUB_TOKEN` for a private repository

#### Scenario: Rejected token

- **GIVEN** a token is set, and the API answers 401
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that the token may be expired or unable to read the repository

### Requirement: Rate limit

When GitHub answers 429, or 403 with `x-ratelimit-remaining: 0`, a `retry-after` header or a rate-limit message, holo SHALL stop sending requests and report an error that the rate limit is reached and when to try again, by default in a minute. Without a token, the error SHALL suggest setting `GITHUB_TOKEN` for the higher limit.

#### Scenario: Anonymous limit used up

- **GIVEN** no token is available, and the API answers 403 with `x-ratelimit-remaining: 0`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error about the rate limit and its reset time that suggests setting `GITHUB_TOKEN`, and checks no plugin

### Requirement: The token stays private

holo SHALL validate repository names as `owner/name` before requesting a release, send the token only to `https://api.github.com`, and follow at most five redirects. An API redirect SHALL stay on that origin; a download may move to another HTTPS origin, which gets no `Authorization` or `X-GitHub-Api-Version` header, and no later redirect back SHALL re-attach them. holo SHALL never put the token, a header, or a download URL in a log line, an error, or stdout, at any verbosity.

#### Scenario: Redirect to asset storage

- **GIVEN** a token is set, and the API answers an asset download with a redirect to another host or port
- **WHEN** the user runs `holo update`
- **THEN** the request to that origin carries neither `Authorization` nor `X-GitHub-Api-Version`

#### Scenario: Redirect bounces back to the API origin

- **GIVEN** a token is set, the API redirects an asset download to another origin, and that host redirects back to the API origin
- **WHEN** holo follows the second redirect
- **THEN** the request back to the API origin carries neither `Authorization` nor `X-GitHub-Api-Version`

#### Scenario: Trace output

- **GIVEN** the token `ghp_example123`, and a download that fails after a redirect to a URL with `?sig=secret456`
- **WHEN** the user runs `holo -vv update`
- **THEN** stderr contains neither `ghp_example123` nor `secret456`

### Requirement: Test API address

A release build of holo SHALL always use `https://api.github.com` and ignore `HOLO_GITHUB_API`. A debug build SHALL use `HOLO_GITHUB_API` when it is set to an `http://` URL on `127.0.0.1` or `localhost`, treat that origin as the API origin, allow plain HTTP only on those hosts, and ignore proxy variables. Any other value SHALL be an error.

#### Scenario: Release build

- **GIVEN** a release build of holo
- **WHEN** the user runs `holo update --check` with `HOLO_GITHUB_API=http://127.0.0.1:9`
- **THEN** holo sends its requests to `https://api.github.com`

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

### Requirement: Safe template rewrites

`holo update` SHALL write a managed file's new version in the service directory it checked, never through a link, with the old file's owner, group, mode, and access ACL, and SHALL fail and leave the file as it is when it can't keep them. When the file changed after holo read it, holo SHALL leave the changed file in place and fail for that service.

#### Scenario: File saved during the update

- **GIVEN** a managed file at an older version, which another program saves under the same name after holo read it
- **WHEN** holo replaces the file
- **THEN** the saved version stays in place, and holo fails for that service with an error that the file changed while the command ran

### Requirement: Stacks that can't be scanned

A registered stack that holo can't scan for managed files, such as one with a service directory that holo may not enter, SHALL be an error for that stack, and holo SHALL continue with the next stack. A registered stack whose directory doesn't exist SHALL give only a warning.

#### Scenario: Service directory holo may not enter

- **GIVEN** a stack registered as `main` with a service directory that holo may not enter
- **WHEN** the user runs `holo update --check`
- **THEN** stdout ends with the line `main  failed`, and holo exits with 1

### Requirement: Hand-edited template files

When a managed file is older and its body doesn't match the checksum, `holo update` SHALL leave it unchanged and log an error that says to copy the changes to keep to `compose.local.yml`, and then to run `holo update --force`, which rewrites every edited file. An equal or newer version SHALL never be rewritten. A malformed header, a managed file behind a link, or a `compose.yml` that isn't a regular file SHALL be an error, even with `--force`. holo SHALL continue, and exit with 1.

#### Scenario: Edited file

- **GIVEN** a managed file at an older version, edited by hand, and another managed file at an older version, unedited
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the edited file unchanged, logs an error that names it and `compose.local.yml`, rewrites the other one, and exits with 1

#### Scenario: Forced update

- **GIVEN** the same edited file
- **WHEN** the user runs `holo update --force`
- **THEN** holo rewrites it at the current version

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

### Requirement: Finish with the new binary

After `holo update` replaces holo's own binary, it SHALL replace its process with the new binary, run with the same arguments and `HOLO_UPDATE_HANDOFF=<installed version>`. A `holo update` started with that variable SHALL skip holo's own release check when its version matches, and otherwise fail with an error that the release's binary reports another version. When starting the new binary fails, holo SHALL fail and ask to run `holo update` again.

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

### Requirement: Check ignores a hand-off

`holo update --check` installs nothing and never hands off. It SHALL ignore `HOLO_UPDATE_HANDOFF`, and check holo's release as usual.

#### Scenario: Inherited hand-off variable

- **GIVEN** `HOLO_UPDATE_HANDOFF` is set, and the latest release of holo is newer than the running one
- **WHEN** the user runs `holo update --check`
- **THEN** holo's line shows the newer release, and holo exits with 0

### Requirement: Updates share the backup lock

`holo update` SHALL take the exclusive `backup.lock` next to the configuration file, shared with `holo backup create`, `holo restore`, `holo plugin add`, and `holo plugin rm`. If another command holds the lock, the update SHALL fail at once and report that the backup lock is held. After a self-update, the lock SHALL close as the new binary starts, and the new binary SHALL take it again before reading the plugin list. `holo update --check` SHALL run without taking the lock.

#### Scenario: Backup running

- **GIVEN** a backup is running
- **WHEN** the user runs `holo update`
- **THEN** holo fails, reports that the backup lock is held, and installs nothing

#### Scenario: Check during a backup

- **GIVEN** a backup is running
- **WHEN** the user runs `holo update --check`
- **THEN** holo checks for releases as usual

#### Scenario: Plugin replacement attempted during an earlier download

- **GIVEN** `holo update` downloads a new release of `alpha` before it reaches the installed plugin `beta`
- **WHEN** the user tries `holo plugin rm beta` and `holo plugin add beta other/repo` with the same lock file
- **THEN** both commands fail and report that the backup lock is held, and the update checks `beta` against its installed repository

### Requirement: Check guidance blocks

In `holo update --check`, after the template rows, each `AGENTS.md` of a guidance folder that has a guidance block SHALL have a row: the path of the file, `guidance <version>`, and then `-> <version>` or `up to date`. A file that holo could not check SHALL be `<path>  failed`, and `--check` SHALL then exit with 1. An `AGENTS.md` link whose target is missing, is not a regular file or cannot be read SHALL have no row, as it has nothing to refresh. `--check` SHALL change no file.

#### Scenario: Older block in a check

- **GIVEN** a guidance folder `/srv/stacks` whose `AGENTS.md` has a block at version 0
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the row `/srv/stacks/AGENTS.md  guidance 0  -> <current version>`, in aligned columns, no file changes, and holo exits with 0

#### Scenario: File without a block in a check

- **GIVEN** a guidance folder whose `AGENTS.md` has no block
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has no row for it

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

`holo update` SHALL read only repositories that a managed file records and that are in `template_repos`, each at most once per run, comparing names without regard to ASCII case. For an unlisted repository, it SHALL send no request, log a warning saying how to add it, leave the file alone, and keep the exit code. For `holo.local/templates`, holo SHALL skip it even if listed, warn that it is a local render without suggesting adding it, and show `repository not listed` in `--check`.

#### Scenario: Repository removed from the list

- **GIVEN** `apps/notes` comes from `example/templates`, which is no longer in `template_repos`
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to `example/templates`, warns that it does not update `apps/notes`, and exits with 0

#### Scenario: No file from a repository

- **GIVEN** no managed file records a repository
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to any template repository

#### Scenario: Locally rendered service in an update or check

- **GIVEN** `apps/plex` comes from `holo.local/templates`, whether or not `holo.local/templates` appears in `template_repos`
- **WHEN** the user runs `holo update` or `holo update --check`
- **THEN** holo sends no request for `holo.local/templates`, leaves `apps/plex` unchanged, and exits with 0
- **AND** `holo update` logs a warning that `holo.local/templates` is a local template render without suggesting `holo config set template_repos`
- **AND** `holo update --check` shows `repository not listed` for `apps/plex`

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

After a rate limit in the template step, `holo update` SHALL send no more network requests, continue using repositories already cached in this run, log that error once, and fail the remaining files from uncached repositories. It SHALL still check the files from built-in templates, finish the command, and exit with 1.

#### Scenario: Rate limit in a check

- **GIVEN** `media/plex` comes from `l3uddz/holo-templates`, for which the API answers 429, and `infra/caddy` is up to date
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the rows `infra/caddy  caddy <version>  up to date` and `media/plex  failed`, stderr has one error about the rate limit, and holo exits with 1

#### Scenario: Cached repository keeps serving after another repository hits a rate limit

- **GIVEN** repo A was already fetched and cached during `holo update --check`, repo B then answers 429, and a later service also comes from repo A
- **WHEN** `holo update --check` continues through the remaining services
- **THEN** the later service from repo A still checks from the cache while repo B reports failed

### Requirement: Check template files from repositories

In `holo update --check`, a file from a repository SHALL have a line in the form of the other template files, with releases as versions: `<stack>/<name>`, `<template> <release>`, and then `-> <release>`, `up to date`, `edited`, `unknown template`, `needs answers`, `repository not listed`, or `invalid tag <tag>`. A template that is missing or invalid in the newer release is an `unknown template`. holo may download the template archive of a repository that has a newer release, to compare the text.

#### Scenario: File from a repository in a check

- **GIVEN** `media/plex` comes from release 1.4.0 of `l3uddz/holo-templates`, and release `v1.5.0` changes the text of `plex`
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the line `media/plex  plex 1.4.0  -> 1.5.0`, in aligned columns, no file changes, and holo exits with 0

### Requirement: Multi-member gzip and early checksum fetch

holo SHALL accept multi-member gzip release archives (concatenated gzip streams) when unpacking updates, and SHALL download and parse `SHA256SUMS` before downloading the release archive so releases missing a matching checksum fail fast without fetching the archive.

#### Scenario: Multi-member gzip release archive

- **GIVEN** a valid release archive compressed as a multi-member gzip stream matching its `SHA256SUMS` entry
- **WHEN** the user runs `holo update`
- **THEN** holo verifies the checksum, extracts the binary from the full stream, and completes the update

#### Scenario: Missing SHA256SUMS line skips archive download

- **GIVEN** a release's `SHA256SUMS` has no entry for the target archive
- **WHEN** the user runs `holo update`
- **THEN** holo fails immediately without downloading the release archive

### Requirement: Built-in template answers during updates

When `holo update` rewrites a built-in managed template that defines questions (`caddy`), it SHALL migrate versions older than the first version with answers using the template's defaults (`http3 = false`), preserve stored `# holo-answers:` across updates from answer-bearing versions, and fail with a `holo docker configure --force` hint without changing the file when an answer-bearing version has damaged answers.

#### Scenario: Migrate Caddy v7 file without answers

- **GIVEN** a stack registered as `infra` whose `caddy/compose.yml` is an unedited managed Caddy file at version 7 (with no `# holo-answers:` line)
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites `caddy/compose.yml` at the current version with `# holo-answers: {"http3":false}`, omits `443/udp`, sets `holo.caddy.servers.protocols: "h1 h2"`, sets the per-namespace TCP sysctls, says to run `holo docker up infra`, and exits with 0

#### Scenario: Preserve stored built-in template answers across future updates

- **GIVEN** a managed Caddy file whose version is older than the binary's version, already at or above the first version with answers, and whose line 3 holds `# holo-answers: {"http3":true}`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites the file at the current version while keeping `http3 = true`, `443/udp`, and `# holo-answers: {"http3":true}`

#### Scenario: Damaged answers in a built-in template file

- **GIVEN** a managed Caddy file whose version is older than the binary's version, already at or above the first version with answers, and whose third line is not a valid `# holo-answers:` JSON object (with its header checksum matching the file body)
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged, logs an error pointing to `holo docker configure --force <stack>/<name>`, and exits with 1
