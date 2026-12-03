## Why

A Pushover message body holds 1,024 characters. The end message lists every saved app before the `Failed`, `Remote`, `Cleanup` and `Free in backup_dir` lines, so with many apps the cut removes them: a run with 36 apps and one failed app never named the failed app or the upload. This change delivers GitHub issue #427.

## What Changes

- Every labelled line of the end message stays, also in a long summary and after the status line of an interrupted run.
- When the lines do not fit, holo shows the largest apps that fit as whole lines, then `• … <N> more apps`.
- A failure list that does not fit ends with `… <N> more`.

## Capabilities

### Modified Capabilities

- `backup-schedule`: notification messages.

## Non-goals

- A second message, or another layout for short summaries.

## Impact

Only long message bodies change. No command, option, preference or generated file changes.
