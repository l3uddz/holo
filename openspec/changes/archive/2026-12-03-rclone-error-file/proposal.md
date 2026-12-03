## Why

rclone's JSON log puts the file of an error in `object` and the reason in `msg`. holo kept only `msg`, so a failed upload check showed `md5 differ` without the archive, and errors on two files looked like one, so holo did not suggest `-v`. This change delivers GitHub issue #359.

## What Changes

- For an error line with an `object`, holo shows `<object>: <msg>`, as rclone's text log does.
- An error on another file counts as another error for the `-v` hint. A follow-on error on the same file still does not.

## Capabilities

### Modified Capabilities

- `backup-remote`: rclone failure message.

## Non-goals

- Showing `object` for notices, where rclone puts the whole remote there.

## Impact

Messages only. No command, option, preference or generated file changes.
