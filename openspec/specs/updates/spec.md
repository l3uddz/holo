# updates Specification

## Purpose

Define how `holo update` finds, checks, and installs new releases of holo itself and of managed plugins from GitHub, so a host stays current without manual downloads, and holo's own requests never send the token anywhere but the GitHub API.

## Requirements

### Requirement: Update holo and its plugins

`holo update` SHALL check holo's own repository, `l3uddz/holo`, first, and then each managed plugin, in name order. For each one whose latest release is newer than the installed version, it SHALL download, check, and install that release, and log an `info` line with the name and both versions. For each one that is current, or newer than the latest release, it SHALL log that it is up to date. It SHALL exit with 0 when every check and install succeeded.

#### Scenario: Newer release of holo

- **GIVEN** holo 0.1.0 is installed and the latest release of `l3uddz/holo` is `v0.1.1`
- **WHEN** the user runs `holo update`
- **THEN** holo replaces its own binary with the one from `v0.1.1`, logs that holo was updated from 0.1.0 to 0.1.1, and exits with 0

#### Scenario: Everything current

- **GIVEN** holo and every managed plugin match their latest releases
- **WHEN** the user runs `holo update`
- **THEN** holo changes no file, logs that each one is up to date, and exits with 0

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for holo and for each managed plugin, in aligned columns: the name, the installed version, and then `-> <latest>`, `up to date`, or `invalid tag <tag>`. A broken plugin's line SHALL be its name and `broken`, and a plugin whose check failed SHALL end in `failed`. It SHALL download no archive and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin is installed
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is the line `holo  0.1.0  -> 0.1.1`, and no file changes

### Requirement: Continue after a failed plugin

When checking or installing one plugin fails, `holo update` SHALL log an error that names the plugin, continue with the next one, and exit with 1 at the end. A failure for holo itself, or a rate limit, SHALL stop the command.

#### Scenario: One plugin's repository is missing

- **GIVEN** the managed plugins `alpha` and `beta`, and the repository of `alpha` returns 404
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error for `alpha`, still updates `beta`, and exits with 1

### Requirement: Release format

holo SHALL read a repository's latest release from `GET /repos/<owner>/<repo>/releases/latest`. It SHALL download the assets `<binary>-x86_64-unknown-linux-musl.tar.gz` and `SHA256SUMS`, where `<binary>` is `holo` or `holo-<name>`. A missing asset SHALL be an error that names it. A build of holo for another target SHALL refuse to install, with an error that names the supported target.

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

#### Scenario: Plugin replaced during the download

- **GIVEN** the plugin `beta` is removed and installed again while `holo update` downloads its new release
- **WHEN** the download ends
- **THEN** holo fails for `beta` with an error that it was replaced, and leaves the new installation unchanged

#### Scenario: Directory not writable

- **GIVEN** holo runs from a directory that the user cannot write to
- **WHEN** the user runs `holo update` and a newer release exists
- **THEN** holo fails with an error that names the directory, and leaves the binary and no temporary file behind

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

When GitHub answers 429, or 403 with `x-ratelimit-remaining: 0`, a `retry-after` header or a rate-limit message, holo SHALL stop sending requests and fail with an error that the rate limit is reached and when to try again, by default in a minute. Without a token, the error SHALL suggest setting `GITHUB_TOKEN` for the higher limit.

#### Scenario: Anonymous limit used up

- **GIVEN** no token is available, and the API answers 403 with `x-ratelimit-remaining: 0`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error about the rate limit and its reset time that suggests setting `GITHUB_TOKEN`, and checks no plugin

### Requirement: The token stays private

holo SHALL send the token only to `https://api.github.com`, and follow at most five redirects. An API redirect SHALL stay on that origin; a download may move to another HTTPS origin, which gets no `Authorization` header. holo SHALL never put the token, a header, or a download URL in a log line, an error, or stdout, at any verbosity.

#### Scenario: Redirect to asset storage

- **GIVEN** a token is set, and the API answers an asset download with a redirect to another host or port
- **WHEN** the user runs `holo update`
- **THEN** the request to that origin carries no `Authorization` header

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
