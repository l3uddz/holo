## Why

Backup skips a stack member it cannot archive, such as a Unix socket, and lists it in the manifest. The manifest is TOML, so a name that is not UTF-8 goes in with U+FFFD. Restore compared that spelling with the real bytes of the live name, so the two never matched: the live socket counted as an extra entry, and `holo restore latest --config` reported an unchanged stack as different and asked for `--overwrite-config`. The restore spec promises to ignore skipped archive entries. This change delivers GitHub issue #444.

## What Changes

- The stack comparison of a restore also matches the U+FFFD spelling of each live path against the skipped entries of the manifest.

## Capabilities

### Modified Capabilities

- `restore`: comparison of existing stacks.

## Non-goals

- A reversible encoding of non-UTF-8 names in the manifest.

## Impact

No command, option, preference or file format changes. Two live names that differ only in bytes that are not UTF-8 are both ignored when one of them was skipped.
