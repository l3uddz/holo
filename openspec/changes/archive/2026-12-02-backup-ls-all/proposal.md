## Why

`holo backup ls` lists the local runs and `holo backup ls --remote` lists the runs on the backup remote. To see which runs exist where, the user must run both commands and compare the names. There is no GitHub issue for this change.

## What Changes

- Add `holo backup ls --all`. It prints one line per run, newest first, for the local runs and the runs on the backup remote together.
- A run that exists in both places gets one line, marked `local+remote`. A run in one place is marked `local` or `remote`.
- `--all` cannot be used with `--remote` or `--host`.
- All three lists (`ls`, `ls --remote` and `ls --all`) start each line with the start time in UTC and its age, such as `2026-12-02 15:56 UTC (3h ago)`, before the run name, and align their columns. The run name stays, because `verify`, `download` and `restore` take it.

## Capabilities

### Modified Capabilities

- `backup` adds the time column and the aligned layout of the run lists.
- `backup-remote` adds the combined list, adds the time to the remote list, and says that `--all` takes no backup lock.

## Non-goals

- Lists of other hosts together with the local runs.
- Times in the local time zone.

## Impact

The change adds one option to `holo backup ls` and changes the layout of its lines, so scripts that split them on two spaces must change. It adds no preference and no generated file. Existing stacks deploy the same way.
