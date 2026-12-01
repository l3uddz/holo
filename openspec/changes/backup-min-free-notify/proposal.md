# Proposal

## Why

- **Free space.** A backup can fill the disk it shares with the apps. The 0.16.0 space check only refuses a run that cannot fit at all. A user with a 400 GB Plex folder wants a margin: skip the backup when the new run would leave less than, for example, 100 GB free. Issue #220.
- **Notifications.** A scheduled backup runs at night, and its result is only in the journal. The user wants a Pushover message when a scheduled backup starts, and another when it ends, with a short summary. A manual `holo backup create` sends nothing. Issue #221.

## What Changes

- **New preference `backup_min_free` (`HOLO_BACKUP_MIN_FREE`).** It is unset by default, which means no minimum. It takes a size such as `100G`, `100GiB`, `512M` or `1T`, in binary units.
  - Before it stops any container, `holo backup create` works out the free space that `backup_dir` would have after the new run: the free space now, minus the estimate of the new run that 0.16.0 already makes.
  - When that is less than `backup_min_free`, holo skips the backup. It logs why with the free space, the estimate, the space left and the minimum. It stops no container, writes no run, uploads nothing and deletes no run, and exits with 1.
  - Without an earlier run to estimate from, the estimate counts as 0.
  - A run that cannot fit at all still fails with the 0.16.0 error.
  - A scheduled skip shows as `failed` in `holo backup schedule show` and as `skipped` in Pushover. That is intended: a missed backup must show.
  - A dry run shows the free space left after the run. When the real run would skip, it warns and lists no actions.
- **New preference `backup_notify` (`HOLO_BACKUP_NOTIFY`).** It is unset by default, which means no notifications. Its only value is `pushover`.
  - The credentials are two variables that the user stores with `holo env set`: `PUSHOVER_APP_TOKEN` and `PUSHOVER_USER_KEY`. holo masks them like every `holo env` value. Like every stored variable, they also go into the config archive and to stacks and plugins.
- **Scheduled runs notify.** The timer's service runs `holo backup create --scheduled`, a hidden flag. Only a run with that flag sends notifications.
  - At the start, holo sends `Backup started on <host>`, with the apps it will back up.
  - At the end, holo sends `Backup finished on <host>`, `Backup failed on <host>`, `Backup skipped on <host>` or `Backup interrupted on <host>`. The message gives the run name, the duration, the apps with their sizes, the run size, failed apps, the upload result, the runs removed and the free space left. A failure before the run starts, such as a held lock, sends one failure message instead.
  - A failed, skipped or interrupted run is sent at Pushover priority 1, and the other messages at 0.
- **Test message.** `holo backup schedule daily|weekly` sends a test message after it installs the timer, when `backup_notify` is set, so the user knows the credentials work. A failed test only warns.
- `holo backup schedule show` says whether scheduled runs notify. It also notes when the service file comes from an older holo and lacks `--scheduled`. Setting the schedule again fixes that.
- A notification that cannot be sent only logs a warning. It never fails or stops the backup.

Changed preferences: `backup_min_free`, `backup_notify` (new). Changed generated files: `holo-backup.service` (`--scheduled`). No other command or option changes.

## Non-goals

- No notification service other than Pushover. Other services stay on the roadmap.
- No notifications for a manual `holo backup create`, `upload`, `restore`, or other commands.
- No retry queue for a notification that failed.
- No size check of an app folder before the run. The estimate comes from the newest healthy run, as in 0.16.0.

## Impact

- Issues: #220 and #221.
- Crates:
  - `holo-config`: the two keys and their validation.
  - `holo-backup`: the minimum check, the notifications and the service file.
  - `holo-http`: reused for the Pushover client.
- **Existing stacks** deploy the same way.
- **Upgrade note:** a schedule set by an older holo keeps working, but sends no notifications. To turn them on, set `backup_notify` and run `holo backup schedule daily` or `weekly` again. `docs/upgrade-notes.md` says so.
