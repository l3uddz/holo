## Why

#345 kept a run that failed its check before the upload out of the healthy runs for local retention. But only runs in the upload window are checked. With three local runs, an empty remote, and both keep counts at 1, two damaged newer runs left the middle one unchecked, so it still counted as healthy and retention deleted the only good run. This change delivers GitHub issue #350.

## What Changes

- In a pass where any check before an upload failed, only local runs confirmed on the remote count toward `backup_keep_local`. Each newer run that uploads becomes the cutoff, so retention does not stall.

## Capabilities

### Modified Capabilities

- `backup-remote`: checks before an upload.

## Non-goals

- Checking every local run before retention.

## Impact

No command, option, preference or generated file changes.
