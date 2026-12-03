## Why

The spec said that after a failed check before an upload, only runs confirmed on the remote count for local retention. A foreign file in the remote run folder also fails that upload, but it fails like a failed copy and does not hold retention, which is intended. And `docs/backup.md` said that a later upload completes an incomplete remote run, which is not true when the remote holds an archive of the same size and time with other bytes. This change delivers GitHub issue #361.

## What Changes

- The spec says "after a failed archive check", and that a foreign file counts like a failed copy.
- `docs/backup.md` tells the user to remove the remote run folder with `rclone purge` and upload again when every try fails with `md5 differ` or `hashes differ`.

## Capabilities

### Modified Capabilities

- `backup-remote`: checks before an upload.

## Non-goals

- Code changes. holo already behaves as the new wording says.

## Impact

Spec and docs only.
