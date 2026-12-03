## Why

`rclone check` can pass with exit 0 while it compared only sizes for some files: it logs a notice such as `2 hashes could not be checked`. That happens on a remote that lists a hash but has none for a file, such as a Swift object above its 5 GiB chunk size, or with `disable_checksum` on S3, B2 or Azure. holo dropped the messages of a successful rclone command, so it published the run without the warning that `docs/backup.md` promises. Reproduced with rclone 1.76.0. This change delivers GitHub issue #368.

## What Changes

- When a passing `rclone check` or `cryptcheck` logs that it could not check some hashes, holo warns that the upload check compares only the sizes of those files, and still uploads.
- That warning and the warning for a remote without a hash are one warning, shown at most once per command.

## Capabilities

### Modified Capabilities

- `backup-remote`: content check of an upload.

## Non-goals

- Failing the upload, or downloading the run again to compare it.

## Impact

One warning. No command, option, preference or generated file changes.
