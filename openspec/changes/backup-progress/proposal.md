# Proposal

## Why

A Plex folder is often about 400 GB, and zstd barely shrinks its images. `holo backup create` then shows `→ archiving plex (snapshot)` and nothing more for 13 minutes or longer. A first upload of that run can take hours, and a restore takes as long as the archive. The user cannot tell whether holo still works or how long it will take. Issue #212.

## What Changes

- holo shows a progress line under each long step: archiving an app, extracting an app during a restore, uploading a run, and downloading a run.
- The line shows the bytes done, the total when holo knows it, the speed, and the time left, for example `12.4 GiB of ~38.2 GiB · 480 MiB/s · about 0:54 left`. A `~` marks an estimated total.
- When stderr is a terminal, holo updates one line for the oldest running step at most five times a second. Holo erases it around other log lines and clears it when all steps end. Without a terminal, holo prints a detail line for each step every 30 seconds. When steps overlap, each progress line starts with the app or run name.
- Archiving counts the compressed bytes that holo saves. Its total is an estimate: the size of the same app's archive in the newest local healthy run, if there is one. Without one, the line shows bytes and speed only.
- Extracting counts the archive bytes that holo feeds to the helper. The total is the archive's size from the manifest.
- Uploading and downloading read rclone's stats from its JSON log, which #209 turned on, with `--stats 5s` and the stats at the notice level.
- Before it stops a container or writes an archive, `holo backup create` compares the free space of `backup_dir` with an estimate of the new run. The estimate is the sum of the same archives in the newest local healthy run. When the space is smaller, holo fails at once and names both sizes. Old runs leave only after the new run is complete, so the new run needs its full size. Without an earlier run, holo notes that it cannot estimate the size and goes on. The Saltbox backup role, which the maintainer pointed to, does a similar check with `du`.

No new command, option, preference or generated file. No `HOLO_*` variable change. `--dry-run` shows no progress.

## Non-goals

- No progress for the archive of the config and stacks, which is small.
- No scan of an app folder before archiving to learn its exact size. On millions of small files that scan takes minutes itself.
- No progress in the Backups view of `holo tui` other than the command's own output.
- No change of the archive format or of the helper protocol.

## Impact

- Issue: #212. It builds on #209 (rclone JSON log).
- Crates: `holo-log` (the progress line and the size format), `holo-backup` (archive, extract, rclone).
- Existing stacks deploy the same way. No migration note.
