## Why

When an archive failed its check before an upload, the upload stopped with exit 1, but local retention still counted the damaged run as healthy. With `backup_keep_local` 1, it deleted the older good run, so no good copy was left anywhere. Ctrl-C during that check also kept hashing every remaining archive while holo held the backup lock. This change delivers GitHub issue #345.

## What Changes

- A run that fails its check before the upload does not count as healthy for local retention in that pass, so the older good run stays.
- A signal stops the check between archives and between reads, and the command exits with 130 as other interrupted remote commands do. A stopped check never counts as a failed one.

## Capabilities

### Modified Capabilities

- `backup-remote`: checks before an upload, and interrupted remote commands.

## Non-goals

- Uploading the older good run in the same pass when `backup_keep_remote` is 1. It uploads after the next healthy backup.
- Stopping the check after a download on a signal.

## Impact

No command, option, preference or generated file changes.
