## Why

`holo backup upload` checked only each local archive's size before an upload, and `rclone check` compares the remote copy with that same local file. An archive whose bytes changed after the backup at the same size uploaded without error, counted as uploaded, and could make remote retention delete the older good run. This change delivers GitHub issue #336.

## What Changes

- Before a run uploads, holo checks each complete archive against the SHA-256 and size in its manifest, and logs `checking <run> before the upload`.
- A mismatch fails that run's upload like other upload errors: a warning, exit 1, nothing copied, no manifest published. Retention counts only confirmed uploads, so the run displaces nothing.

## Capabilities

### Modified Capabilities

- `backup-remote`: checks before an upload, and the upload output.

## Non-goals

- Checking archives again on the remote side beyond `rclone check`.

## Impact

Each upload reads every archive once more. No command, option, preference or generated file changes.
