## Why

Remote expiry renamed `manifest.toml` to `holo-expiring` and then ran `rclone purge` on the run folder (#343). On backends that delete file by file, such as local and SFTP, a purge that failed half way could delete `holo-expiring` and leave archives behind. The folder then had neither file, so holo never finished it. Reproduced with rclone v1.76.0 on the local backend. This change delivers GitHub issue #351.

## What Changes

- holo removes a marked run in two steps: `rclone delete <run> --exclude /holo-expiring`, then `rclone purge <run>`. The marker goes last, so a removal that stops half way always leaves it for the next run. Expiry and the step that finishes earlier expiries use the same steps.

## Capabilities

### Modified Capabilities

- `backup-remote`: remote expiry, and finishing an interrupted expiry.

## Non-goals

- Removing empty folders that a failed final purge can leave.

## Impact

One more rclone call per removed run. No command, option, preference or generated file changes.
