# Proposal

## Why

holo is installed from GitHub releases (#14), but each update repeats the download, checksum and install by hand. On a production host that is slow and error-prone, especially while acceptance testing turns up fixes. `holo-<name>` plugins have no install or update path at all. This change delivers issue #19.

## What Changes

- **`holo update`** checks the latest release of holo and of every registered plugin. Each one with a newer version is downloaded, checked against its release's `SHA256SUMS`, and replaced atomically: holo's own binary in place, and a plugin's binary in its install directory. `holo update --check` only reports what would change. The exit codes are: 0 when everything is current or updated, 1 on an error.
- **`holo plugin add <name> <owner/repo>`** registers a plugin and installs its latest release. The binary goes into the directory that holds holo's own binary, as `holo-<name>`, and holo runs it from there first. `holo plugin ls` lists registered plugins with their installed versions. `holo plugin rm <name>` unregisters a plugin and removes the binary holo installed.
- **The registry** is a new `[plugins]` table in holo's config file. It records each plugin's repository and installed version, as `[stacks]` records stacks.
- **Releases.** holo talks to the GitHub REST API over HTTPS itself, with rustls and the system's CA certificates. Every repository must publish the format of #14: `<binary>-x86_64-unknown-linux-musl.tar.gz`, holding `<binary>`, plus `SHA256SUMS`, with names that are the same in every release.
- **Token.** For private repositories, holo sends a GitHub token from `GITHUB_TOKEN` or `GH_TOKEN` in its environment, or from `GITHUB_TOKEN` stored with `holo env`. It never logs the token, never puts it in an error, and sends it only to the API origin (`https://api.github.com`). In particular, it drops the token when GitHub redirects a download to its asset storage.
- **Versions** are compared as `vMAJOR.MINOR.PATCH`. A pre-release, or a tag that doesn't parse, is never installed.
- **Dependencies:**
  - `ureq` with rustls and `rustls-native-certs`, for HTTPS;
  - `flate2` and `tar`, for the archive;
  - `sha2`, for the checksum.

  `deny.toml` allows ISC, the licence of `ring`, as the maintainer approved.
- **README:** a section on updating, plugin installation, and the token.

## Non-goals

- Template updates. Issue #20 covers them.
- Other targets than `x86_64-unknown-linux-musl`, hosts other than GitHub, signing, and rollback.
- Updating a plugin that wasn't installed through `holo plugin add`.
- A downgrade, or pinning a version.

## Capabilities

### New Capabilities

- `updates`: `holo update` and `--check`, how releases are found, downloaded, checked and installed, and token handling.
- `plugin-registry`: `holo plugin add`, `ls` and `rm`, and the `[plugins]` table.

### Modified Capabilities

- `cli`: the built-in commands gain `plugin` and `update`, so those names no longer reach a `holo-plugin` or `holo-update` plugin. holo also looks for `holo-<name>` in its own directory before `PATH`, so an installed plugin runs even when that directory is not on `PATH`.

## Compatibility

Existing stacks and commands behave the same. The names `update` and `plugin` become built-in, so a plugin called `holo-update` or `holo-plugin` can no longer be run through holo. There are no users yet, so this needs no migration note.

## Impact

- New crate `crates/holo-update`, for `holo update` and `holo plugin`: the GitHub client, archive and checksum handling, and atomic install.
- `crates/holo-config`: the `[plugins]` table in the config file, with read, write and validation.
- `crates/holo/src/main.rs`: the two commands. `crates/holo/src/plugin.rs`: the lookup in holo's own directory.
- `crates/holo/tests/cli.rs`: end-to-end tests against a local HTTP server started by the test, with no network.
- `Cargo.toml`, `Cargo.lock`, `deny.toml`, `README.md`, `AGENTS.md`, and the specs `cli`, `updates` and `plugin-registry`.
