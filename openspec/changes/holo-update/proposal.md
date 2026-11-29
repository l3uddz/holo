# Proposal

## Why

holo is installed from GitHub releases (#14), but each update repeats the download, checksum and install by hand. On a production host that is slow and error-prone, especially while acceptance testing turns up fixes. `holo-<name>` plugins have no install or update path at all. This change delivers issue #19.

## What Changes

- **`holo update`** checks the latest release of holo and of every installed plugin. Each one with a newer version is downloaded, checked against its release's `SHA256SUMS`, and replaced atomically. `holo update --check` only reports what would change.
- **`holo plugin add <name> <owner/repo>`** installs the latest release of `holo-<name>` from a repository. `holo plugin ls` lists the installed plugins with their versions. `holo plugin rm <name>` removes one.
- **Managed plugins** live in their own directory, `~/.local/share/holo/plugins/<name>/` (under `XDG_DATA_HOME`). Each one holds the binary and a `release.toml` with its repository and version, so the binary and its record are in one place and the config file doesn't change. holo runs a managed plugin before looking on `PATH`. A `holo-<name>` that holo didn't install still runs from `PATH` as today.
- **Releases.** holo talks to the GitHub REST API over HTTPS itself, with rustls and the system's CA certificates. Every repository must publish the format of #14: `<binary>-x86_64-unknown-linux-musl.tar.gz`, holding `<binary>`, plus `SHA256SUMS`, with names that are the same in every release.
- **Token.** holo sends a GitHub token from `GITHUB_TOKEN` or `GH_TOKEN` in its environment, or from `GITHUB_TOKEN` stored with `holo env`. A token is needed for private repositories, and recommended for public ones, because GitHub allows 5,000 requests an hour with one and 60 without. holo's own requests send the token only to `https://api.github.com`, and drop it when GitHub redirects a download to its asset storage. holo never logs it or puts it in an error.
- **Versions** are release tags of the form `vMAJOR.MINOR.PATCH`. Any other tag is never installed.
- **Tests** point holo at a local server through `HOLO_GITHUB_API`. Only debug builds read it, so a release binary always talks to `https://api.github.com`.
- **Dependencies:**
  - `ureq` with rustls, the `ring` provider and `rustls-native-certs`, for HTTPS;
  - `flate2` and `tar`, for the archive;
  - `sha2`, for the checksum.

  `deny.toml` allows ISC, for `ring`, and BSD-3-Clause, for `subtle`, which rustls requires, as the maintainer approved. CI also builds the static musl binary, because `ring` compiles C code, and installs `musl-tools` for it.
- **README:** a section on updating, plugin installation, and the token.

## Non-goals

- Template updates. Issue #20 covers them.
- Other targets than `x86_64-unknown-linux-musl`, hosts other than GitHub, signing, and rollback.
- Updating a plugin that wasn't installed through `holo plugin add`.
- A downgrade, or pinning a version.
- Locking against two updates at the same time. Every write is an atomic rename, so the last one wins.

## Capabilities

### New Capabilities

- `updates`: `holo update` and `--check`, how releases are found, downloaded, checked and installed, and token handling.
- `plugin-registry`: `holo plugin add`, `ls` and `rm`, and the managed plugins directory.

### Modified Capabilities

- `cli`:
  - The built-in commands gain `plugin` and `update`, so those names no longer reach a `holo-plugin` or `holo-update` plugin.
  - holo runs a managed plugin before looking on `PATH`.
  - `holo update` can report one error for each plugin that failed.

## Compatibility

Existing stacks, commands and config files behave the same. The names `update` and `plugin` become built-in, so a plugin called `holo-update` or `holo-plugin` can no longer be run through holo. There are no users yet, so this needs no migration note.

## Impact

- New crate `crates/holo-update`, for `holo update` and `holo plugin`: the GitHub client, archive and checksum handling, the plugins directory, and atomic install.
- `crates/holo/src/main.rs`: the two commands. `crates/holo/src/plugin.rs`: the lookup of managed plugins.
- `crates/holo/tests/cli.rs`: end-to-end tests against a local HTTP server started by the test, with no network.
- `mise.toml` and `.github/workflows/ci.yml`: a musl build check.
- `Cargo.toml`, `Cargo.lock`, `deny.toml`, `README.md`, `AGENTS.md`, and the specs `cli`, `updates` and `plugin-registry`.
