# Proposal

## Why

`holo tui` shows stacks and services, but not backups. To see the runs, their size, the copies on the remote, or the schedule, the user must open the command list and run `backup ls`, `backup ls --remote` and `backup schedule show` one by one. The maintainer asked for a backups view in the terminal UI as part of #205, before PR #206 merges.

## What Changes

- `holo tui` gets a backups view. The key `b` switches the main area between the stacks view and the backups view.
- The backups view shows three summary lines and one table:
  - Local: the number of runs in `backup_dir`, their total size, and the folder.
  - Remote: the number of runs on `<backup_remote>/<host>` and their total size, or `not set`, `listing…`, or the listing error.
  - Schedule: `daily 03:00`, `weekly sun 03:00` or `off`, with the next run and the last result, as `holo backup schedule show` prints them.
  - A table of runs, newest first, from `backup_dir` and the remote together: run name, state, number of apps, size, and where the run is (`local`, `remote` or `both`).
- Keys in the backups view: `c` runs `holo backup create`, `u` runs `holo backup upload`, `v` runs `holo backup verify <run>`, `d` runs `holo backup download <run>`, and Enter opens an action menu for the selected run with verify, restore dry run, restore, download, and more commands. Create, upload and restore ask for confirmation, as they do from the command list.
- The local runs and the schedule refresh with the screen every three seconds while the view shows. The remote list runs `rclone` only when the view opens and its last list is older than five minutes or failed, when the user presses `r`, and after a command ends while the view shows.
- `holo backup ls`, `holo backup ls --remote` and `holo backup schedule show` print the same facts from shared code. Their output does not change.

No new command, option, preference or generated file. No `HOLO_*` variable changes.

## Non-goals

- No change to what the backup commands do, and no new backup command.
- No editing of the schedule or of preferences from the view. The command list still offers `backup schedule daily|weekly|off` and `config set`.
- No size of the remote beyond the host folder, and no free space of the remote.
- No automatic remote listing on every refresh, to keep provider API calls low.

## Impact

- Issue: #205 (part of the same PR, #206).
- Crates: `holo-backup` exposes run, remote and schedule summaries; `holo-tui` depends on `holo-backup`.
- Existing stacks deploy the same way. No migration note.
