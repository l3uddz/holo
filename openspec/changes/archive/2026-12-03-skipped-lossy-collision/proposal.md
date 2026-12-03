## Why

#447 made the stack comparison of a restore match the U+FFFD spelling of each path against the skipped manifest entries, on both sides. A skipped special file and an archived regular file whose names differ only in bytes that are not UTF-8 have the same lossy spelling, so the archived file was hidden too. When it was later deleted or changed, `holo restore --config` reported `skip identical`, also with `--overwrite-config`, and never restored it. Found in review round 22. This change delivers GitHub issue #450.

## What Changes

- The comparison reads the archive first, matching skipped entries by exact path only.
- For a live path, the U+FFFD spelling counts only where the archive holds no member of those exact bytes.

## Capabilities

### Modified Capabilities

- `restore`: comparison of existing stacks.

## Non-goals

- Keeping the manifest's skipped names apart from live entries that holo cannot read.

## Impact

No command, option, preference or file format changes.
