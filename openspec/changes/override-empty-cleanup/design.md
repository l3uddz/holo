# Design

## Context

- `local_yaml::unset` removes the entry's line, and the map's header when the entry was the map's only one. `Found` already knows the blocks of `services` and of the service.
- A `Block` runs from its header to the next content line that is not deeper. Comments and blank lines inside it belong to it.
- `Override::apply_flags` in `overrides.rs` writes the new text with `Dir::replace` or `Dir::create`, validates the stack, and on a failure puts the old file back with `Override::restore`. `Dir::remove(name, version)` removes a file only while it is still that version.
- `compose::generate` includes `compose.local.yml` only when it exists, so a deleted file simply drops out of the configuration.

## Decisions

### 1. Which lines go

After it picks the entry and the map's header, `unset` checks the service's block: when every other line in it is blank or among the lines that go, the service's header goes too. Then it does the same for the block of `services`, with the service's lines counted as going.

- A comment counts as content, so it keeps its block. The comments of the editor's skeleton sit under the service, so a skeleton keeps its service.
- Blank lines never keep a block, and stay in the file.

### 2. An empty file

When the new text holds only blank lines and the file existed, `apply_flags` deletes the file with `Dir::remove` against the version it read, and logs `removed <path>: nothing was left in it`.

- **Validation:** the check runs as after any edit, now without the file.
- **Rollback:** `restore` creates the file again with the old bytes, through `Dir::create`, which fails when another file appeared meanwhile. The new file gets the user's umask, not the old file's mode or ACL, because `Dir` has no way to create a file with old metadata.
  - That only matters when the check fails without the file. Removing an empty service, a label or a variable cannot make a stack invalid, so this rollback is in practice never needed. It exists so a failure still leaves the file as it was.

Alternative: write the empty text and keep the file. Rejected: an empty `compose.local.yml` is still clutter, and Compose may refuse an empty included file.

### 3. Tests

- **`local_yaml.rs`:**
  - the last label of the only service leaves no line;
  - the last label of one of two services leaves the other;
  - a service that keeps another key or a comment stays;
  - `services` with another service stays;
  - a top-level key besides `services` stays.
- **End to end in `cli.rs`:**
  - set and then unset a label deletes the file;
  - a file with a comment keeps it;
  - a failed check after the delete puts the file back.

## Risks / Trade-offs

- [A file put back after a failed check loses its mode and ACL] → Only when the check fails without the file, which removing entries does not cause. The README's file rules are unchanged otherwise.
