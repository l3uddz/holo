# Proposal

## Why

`holo backup create` runs only by hand, and holo never deletes a run, so `backup_dir` grows until the disk is full. Every run also stays on the host, so a lost disk loses the backups too. Most users want a daily or weekly backup that keeps a few runs on the host and a longer history somewhere else, such as Google Drive. This change delivers issue #205.

## What Changes

- New preference `backup_remote` (`HOLO_BACKUP_REMOTE`), no default: an rclone remote, such as `holo_backup:` or `holo_backup:servers`. The user sets the remote up with `rclone config`, so any rclone provider works (Google Drive, S3, and others). When it is set, `holo backup create` uploads each finished run to `<backup_remote>/<host>/<run>`, where `<host>` is the host name that the manifest records. holo does not encrypt; an rclone `crypt` remote encrypts if the user wants that.
- New preferences `backup_keep_local` (`HOLO_BACKUP_KEEP_LOCAL`, default `2`) and `backup_keep_remote` (`HOLO_BACKUP_KEEP_REMOTE`, default `14`): how many of the newest healthy runs (every archive complete) holo keeps in `backup_dir` and on the remote. Runs with a failed app never push a healthy run out. After each `holo backup create`, holo deletes older runs. While `backup_remote` is set, it never deletes a local run that should be on the remote but is not there yet. On the remote it only deletes runs of its own host that hold holo's `manifest.toml`.
- `holo backup create` also uploads earlier local runs that are not on the remote yet and that the remote should keep, for example after a failed upload.
- New command `holo backup upload`: uploads every local run that is not on the remote yet, without making a new run.
- New command `holo backup download <run|latest>`: copies a run from the remote into `backup_dir`, so that `holo restore` and `holo backup verify` can use it.
- `holo backup ls --remote`: lists the runs on the remote, newest first.
- New command `holo backup schedule`: `holo backup schedule daily [--at HH:MM]`, `holo backup schedule weekly [--day <day>] [--at HH:MM]`, `holo backup schedule off`, and `holo backup schedule show` for the schedule, the next run and the result of the last one. It writes a systemd user timer and service in `~/.config/systemd/user/` (`holo-backup.timer`, `holo-backup.service`) that run `holo backup create`, and turns on lingering so the timer runs without a login.
- The terminal UI asks for confirmation before `backup upload` and `backup schedule off`.
- Changed rules: the backup spec says "holo SHALL never delete a run". Retention now deletes runs older than the newest `backup_keep_local` healthy runs. `holo backup create` exits with 1 when an upload or a deletion fails, even when every archive was written.

Non-goals:
- No encryption by holo, no upload through any tool other than rclone, and no built-in Google sign-in.
- No weekly or monthly tiers in retention: two counts only, because most users back up daily or weekly.
- No cron and no container-based scheduler. No email or chat alerts on failure; the result shows in `holo backup schedule` and in the journal.
- No restore straight from the remote: the user downloads a run first.
- holo does not install rclone or configure remotes.

Existing stacks deploy exactly as before. No stack file or generated file changes. Local runs older than the two newest complete runs are deleted on the next `holo backup create` after the update, so docs/upgrade-notes.md gets a note that says so and how to keep more (`holo config set backup_keep_local <n>`).

## Capabilities

### New Capabilities
- `backup-remote`: uploading runs to an rclone remote, listing and downloading them, and keeping the newest runs there.
- `backup-schedule`: running `holo backup create` daily or weekly with a systemd user timer, and showing its state.

### Modified Capabilities
- `backup`: local retention after a run, which replaces "holo never deletes a run", and the upload step at the end of `holo backup create`.
- `host-preferences`: the keys `backup_remote`, `backup_keep_local` and `backup_keep_remote`, their defaults and validation.
- `terminal-ui`: confirmation before `backup upload` and `backup schedule off`.

## Impact

- `crates/holo-config`: three new keys in `key.rs`.
- `crates/holo-backup`: new modules for rclone, retention and the schedule; `holo backup create`, `ls` and the new subcommands in `lib.rs`.
- `crates/holo-tui`: the palette reads the CLI tree, so the new subcommands appear by themselves; `action.rs` adds the two confirmations.
- Host tools: `rclone` on `PATH` when `backup_remote` is set; `systemctl --user`, `systemd-analyze` and `loginctl` for the schedule. holo checks each and names what is missing.
- Docs: `docs/backup.md` (schedule, retention, remote, download) and `docs/upgrade-notes.md`; `README.md` roadmap loses the scheduling and upload items. Encryption stays on the roadmap as an rclone `crypt` note.
- Tests: fake `rclone`, `systemctl` and `loginctl` scripts in `crates/holo/tests/backup.rs`.
