# Proposal

## Why

Since the generated Compose files became hidden (#139), holo removes the
former `compose.auto*.yml` files without a word. The user can't tell where
they went. Issue l3uddz/holo#142 asks for one line per removed file.

## What Changes

- holo logs `removed <former name>: holo now writes <new name>` for each
  former file it removes.
- `up` and `down` log it only after the project folder check passes, since
  a refusal puts the files back. `config` logs it with the generate line.

## Capabilities

### Modified Capabilities

- `compose-generation`: the removal of former generated files is logged.

## Impact

`crates/holo-docker/src/deploy.rs`, the CLI tests, the compose-generation
spec and `docs/upgrade-notes.md`. No new command, option or file.
