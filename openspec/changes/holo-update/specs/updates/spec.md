## Purpose

Define how `holo update` finds, checks, and installs new releases of holo itself and of registered plugins from GitHub, so a host stays current without manual downloads, and the token for private repositories never leaks.

## ADDED Requirements

### Requirement: Update holo and its plugins

`holo update` SHALL check holo's own repository, `l3uddz/holo`, first, and then each registered plugin, in name order. For each one whose latest release is newer than the installed version, it SHALL download, check, and install that release, and log an `info` line with the name and both versions. For each one that is current, it SHALL log that it is up to date. It SHALL exit with 0 when every check and install succeeded.

#### Scenario: Newer release of holo

- **GIVEN** holo 0.1.0 is installed and the latest release of `l3uddz/holo` is `v0.1.1`
- **WHEN** the user runs `holo update`
- **THEN** holo replaces its own binary with the one from `v0.1.1`, logs that holo was updated from 0.1.0 to 0.1.1, and exits with 0

#### Scenario: Everything current

- **GIVEN** holo and every registered plugin match their latest releases
- **WHEN** the user runs `holo update`
- **THEN** holo changes no file, logs that each one is up to date, and exits with 0

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for each of holo and the registered plugins: the name, the installed version, and the latest version, or `up to date`. It SHALL download no archive and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin is registered
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is `holo  0.1.0 -> 0.1.1`, padded to align the columns, and no file changes

### Requirement: Continue after a failed plugin

When checking or installing one plugin fails, `holo update` SHALL log an error that names the plugin, continue with the next one, and exit with 1 at the end. A failure for holo itself SHALL stop before any plugin.

#### Scenario: One plugin's repository is missing

- **GIVEN** the registered plugins `alpha` and `beta`, and the repository of `alpha` returns 404
- **WHEN** the user runs `holo update`
- **THEN** holo logs an error for `alpha`, still updates `beta`, and exits with 1

### Requirement: Release format

holo SHALL read a repository's latest release from `GET /repos/<owner>/<repo>/releases/latest`. It SHALL download the assets `<binary>-x86_64-unknown-linux-musl.tar.gz` and `SHA256SUMS`, where `<binary>` is `holo` or `holo-<name>`. A missing asset SHALL be an error that names it.

#### Scenario: Missing asset

- **GIVEN** the latest release of a plugin's repository has no `SHA256SUMS`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that plugin with an error that names `SHA256SUMS`, and installs nothing for it

### Requirement: Checksum before install

holo SHALL compute the SHA-256 of the downloaded archive and compare it with the line for that archive in `SHA256SUMS`. On a mismatch, or with no line for the archive, it SHALL install nothing and fail with an error that names the archive. The archive SHALL contain the file `<binary>` at its top level; holo SHALL extract only that file, and never write outside its target directory.

#### Scenario: Wrong checksum

- **GIVEN** the archive's SHA-256 differs from its line in `SHA256SUMS`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that the checksum of the archive does not match, and the installed binary is unchanged

#### Scenario: Archive without the binary

- **GIVEN** the archive holds no top-level `holo`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that the archive has no `holo`, and the installed binary is unchanged

### Requirement: Atomic install

holo SHALL write a new binary to a new temporary file in the target directory, with mode 0755, and then rename it over the old one. So the binary is either the old or the new file, never a partial one. holo's own target is the file it runs from. When the directory is not writable, holo SHALL fail with an error that names the directory and changes nothing.

#### Scenario: Directory not writable

- **GIVEN** holo runs from a directory that the user cannot write to
- **WHEN** the user runs `holo update` and a newer release exists
- **THEN** holo fails with an error that names the directory, and leaves the binary and no temporary file behind

### Requirement: Versions

holo SHALL compare a release's tag as `v` followed by `MAJOR.MINOR.PATCH`, each a decimal number, and install it only when it is greater than the installed version. A tag with a pre-release part or any other form SHALL never be installed; `holo update` SHALL log that it skips it.

#### Scenario: Pre-release tag

- **GIVEN** the latest release of `l3uddz/holo` is tagged `v0.2.0-rc.1`
- **WHEN** the user runs `holo update`
- **THEN** holo installs nothing for holo and logs that it skips the tag

### Requirement: GitHub token

When `GITHUB_TOKEN` or `GH_TOKEN` is set and non-empty in holo's environment, in that order, or else `GITHUB_TOKEN` is stored with `holo env`, holo SHALL send it as a bearer token to the GitHub API. Without one, holo SHALL send no `Authorization` header. Without a token, a 401, 403 or 404 for a repository SHALL fail with a hint to set `GITHUB_TOKEN` for a private repository. With a token, it SHALL fail with a hint that the token may be expired or lack read access to the repository.

#### Scenario: Private repository without a token

- **GIVEN** no token is available, and the API answers 404 for `l3uddz/holo`
- **WHEN** the user runs `holo update`
- **THEN** holo fails with an error that names the repository and says to set `GITHUB_TOKEN` for a private repository

### Requirement: The token stays private

holo SHALL send the token only to the API origin: the scheme, host and port of the API address. It SHALL follow a download redirect to any other origin without the `Authorization` header. It SHALL never write the token to a log line, an error, or stdout, at any verbosity.

#### Scenario: Redirect to asset storage

- **GIVEN** a token is set, and the API answers an asset download with a redirect to another host or port
- **WHEN** the user runs `holo update`
- **THEN** the request to that origin carries no `Authorization` header

#### Scenario: Trace output

- **GIVEN** the token `ghp_example123`
- **WHEN** the user runs `holo -vv update`
- **THEN** stderr does not contain `ghp_example123`

### Requirement: API address

holo SHALL use `https://api.github.com` unless `HOLO_GITHUB_API` is set. That value SHALL be an `https://` URL, or an `http://` URL on `127.0.0.1` or `localhost` for tests; any other value SHALL be an error. holo SHALL never use plain HTTP for another host.

#### Scenario: Plain HTTP to a remote host

- **WHEN** the user runs `holo update` with `HOLO_GITHUB_API=http://192.0.2.1`
- **THEN** holo fails with an error that the API address must use HTTPS
