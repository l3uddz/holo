## Why

`holo backup ls` lists the local runs and `holo backup ls --remote` lists the runs on the backup remote. To see which runs exist where, the user must run both commands and compare the names. There is no GitHub issue for this change.

## What Changes

- Add `holo backup ls --all`. It prints one line per run, newest first, for the local runs and the runs on the backup remote together.
- A run that exists in both places gets one line, marked `local+remote`. A run in one place is marked `local` or `remote`.
- `--all` cannot be used with `--remote` or `--host`.

## Capabilities

### Modified Capabilities

- `backup-remote` adds the combined list and says that it takes no backup lock.

## Non-goals

- Lists of other hosts together with the local runs.
- Changes to the output of `holo backup ls` and `holo backup ls --remote`.

## Impact

The change adds one option to `holo backup ls`. It adds no preference and no generated file. Existing stacks deploy the same way.
