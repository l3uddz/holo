# Proposal

## Why

A service created with `holo docker new --template dockflare` keeps the pinned images and settings of the holo version that created it. When a template changes, for example to newer image tags, existing services never get the change, because the file is the user's to edit and holo has no safe way to rewrite it. This change delivers issue #20.

## What Changes

- **Managed template files.**
  - A file created from a built-in template is now holo-managed.
  - Its first line records the template, the template's version, the service name, and a SHA-256 of the rest of the file.
  - Its comments say that the user's own changes go in the service's `compose.local.yml`, which holo already merges over it.
  - Files from `--image` stay the user's to edit, as before.
- **Template versions.** Each built-in template has a version number in the code. A unit test pins the template's content to its version, so changing a template without raising its version fails the tests.
- **`holo update` also updates templates.** After holo and its plugins, it looks at every service of every registered stack whose `compose.yml` has the header. For each one, it renders the current built-in template for the recorded service name, with the same variables.
  - When the recorded version is older, holo rewrites the file, atomically, and says to run `holo docker up` to apply it.
  - When the file's checksum shows a hand edit, holo refuses, explains how to move the edit to `compose.local.yml`, and continues. `holo update --force` rewrites the file anyway.
  - `holo update --check` lists these services too, and changes nothing.
- **Finish with the new binary.** When `holo update` replaces holo itself, the running process still holds the old templates. holo runs the new binary with the same arguments to finish the update, and exits with its exit code. A guard stops a second hand-off, for example when a release's binary reports the wrong version.
- **README:** managed templates, `compose.local.yml` for changes, `--force`, and how to adopt a service that was created before this change.

## Non-goals

- Community or remote templates.
- Merging hand edits into a managed file.
- Deploying the updated services. `holo update` only rewrites files.
- Services outside registered stacks.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: files from `--template` are managed and carry a header.
- `updates`: `holo update` updates managed template files, `--force`, and the hand-off to a new binary.

## Compatibility

- Existing stacks deploy the same way. The header is a Compose comment.
- A service created from a template before this change has no header, so `holo update` leaves it alone. The README explains how to adopt one.
- There are no users yet, so no migration note is needed.

## Impact

- `crates/holo-docker`:
  - `scaffold.rs` writes the header;
  - a new `managed.rs` reads the header, checks it and re-renders;
  - `lib.rs` exposes the template update to `holo-update`.
- `crates/holo-update`: `update.rs` calls it after the plugins, prints its rows with theirs, and hands off to the new binary after a self-update. `lib.rs` adds `--force`.
- `crates/holo-update/Cargo.toml` depends on `holo-docker`.
- Tests in `crates/holo-docker` and `crates/holo/tests/update.rs`, `README.md`, `AGENTS.md`, and the specs `service-management` and `updates`.
