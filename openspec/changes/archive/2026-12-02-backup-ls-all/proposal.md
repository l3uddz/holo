## Why

`holo backup ls` lists the local runs and `holo backup ls --remote` lists the runs on the backup remote. To see which runs exist where, the user must run both commands and compare the names. There is no GitHub issue for this change.

## What Changes

- Add `holo backup ls --all`. It prints one line per run, newest first, for the local runs and the runs on the backup remote together.
- A run that exists in both places gets one line, marked `local+remote`. A run in one place is marked `local` or `remote`.
- `--all` cannot be used with `--remote` or `--host`.
- All three lists (`ls`, `ls --remote` and `ls --all`) put the age of each run after its name, such as `20261202T155647Z (3h ago)`, and align their columns.

## Capabilities

### Modified Capabilities

- `backup` adds the age and the aligned layout of the run lists.
- `backup-remote` adds the combined list, adds the age to the remote list, and says that `--all` takes no backup lock.

## Non-goals

- Lists of other hosts together with the local runs.
- Dates in another format or time zone.

## Impact

The change adds one option to `holo backup ls` and changes the layout of its lines, so scripts that split them on two spaces must change. It adds no preference and no generated file. Existing stacks deploy the same way.
