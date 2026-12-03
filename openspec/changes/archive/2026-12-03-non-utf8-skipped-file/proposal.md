## Why

`holo backup create` lists a skipped stack file in the manifest. When its name is not UTF-8, writing `manifest.toml` fails at the end of the run, after every app was archived: the run stays `.partial`, and every later backup fails the same way. The spec promises that holo "finishes the run". This change delivers GitHub issue #439.

## What Changes

- holo records such a name in the manifest with U+FFFD in place of each invalid sequence, as its warning already shows it, and finishes the run.
- Names that are UTF-8 do not change, so existing manifests and restores stay the same.

## Capabilities

### Modified Capabilities

- `backup`: config archive.

## Non-goals

- A reversible encoding of such names in the manifest.

## Impact

Only the manifest entry of a skipped file whose name is not UTF-8 changes. A restore does not match that entry with the live file. While the live file stays unreadable, the comparison still ignores it.
