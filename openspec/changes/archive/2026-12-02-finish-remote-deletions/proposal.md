## Why

Remote expiry deleted a run's `manifest.toml`, then purged the folder. When the purge failed, the folder stayed without a manifest, and holo never deletes such a folder, so its archives took remote space until the user ran `rclone purge`. The maintainer chose that holo finishes these deletions itself. This change delivers GitHub issue #343.

## What Changes

- Expiry moves `manifest.toml` to a marker `holo-expiring` with `rclone moveto` before the purge.
- Before its uploads, each upload or backup purges every run folder of its host that has the marker and no manifest, and logs `· finished removing run <name> from the remote`.
- Folders with neither file, such as an interrupted upload, stay in place as before.

## Capabilities

### Modified Capabilities

- `backup-remote`: remote expiry, and a new requirement to finish an interrupted expiry.

## Non-goals

- Removing interrupted uploads; a later upload of the same run still completes them.

## Impact

No command, option or preference changes. Remote folders that an older holo left without a manifest stay in place; the docs keep the `rclone purge` advice for them.
