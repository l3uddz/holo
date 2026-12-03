## Why

The scheduled backup messages are hard to read on a phone. The end message packs the run name, every app and the counts into run-on lines, and it shows lines such as `0 remote runs` that say nothing. This change delivers GitHub issue #425.

## What Changes

- holo sends every backup message in Pushover's HTML mode, with one fact per line and a bold label before it: `Run`, `Apps`, `Failed`, `Remote`, `Cleanup` and `Free in backup_dir`.
- The run shows as a time, such as `2026-12-03 06:00 UTC`, and the duration as `21s`, `1m 05s` or `1h 02m`.
- The end message lists one app per line, largest first. It leaves out a zero count of removed runs, and the `Cleanup` line when nothing was removed.
- holo escapes names and reasons for HTML. When it cuts a long message, it drops a tag, entity or label that the cut split.

## Capabilities

### Modified Capabilities

- `backup-schedule`: notification messages.

## Non-goals

- Other notification services, or a setting to turn the layout off.

## Impact

Only the text and the `html` field of Pushover requests change. No command, option, preference or generated file changes.
