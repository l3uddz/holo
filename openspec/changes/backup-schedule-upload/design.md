# Design

## Context

`holo backup create` (`crates/holo-backup/src/run.rs`) takes `backup.lock`, writes a run as `<time>.partial`, and renames it when it ends (`manifest.rs`). `verify.rs` lists runs and verifies archives. `signals.rs` turns SIGINT, SIGTERM and SIGHUP into a cancellation that the run checks between steps, and `proc.rs` runs Docker commands in their own process groups. No code deletes a run. The host name in `manifest.toml` comes from the `hostname` preference or `/proc/sys/kernel/hostname` (`Manifest::new`). Preferences live in `crates/holo-config/src/key.rs`. The TUI builds its palette from the clap tree, so new subcommands reach it with no TUI code.

See proposal.md for the motivation and the user's choices: rclone for upload, a systemd user timer, no encryption by holo, a few runs locally and more on the remote.

## Goals / Non-Goals

**Goals:**
- Retention that can never delete the only copy of a run while a remote is set.
- An upload that is safe to interrupt and repeat, on any rclone provider, without server-side moves.
- A schedule that the user can set, show and remove with one command each, and that survives `holo update`.

**Non-Goals:**
- Parallel uploads, bandwidth limits, or rclone flags in holo preferences. A user who needs them sets them in rclone's config or environment (`RCLONE_*` variables pass through).
- Locking against a second host that writes into the same host folder on the remote.

## Decisions

### Modules

All new code lives in `crates/holo-backup`; no new crate.

- `retention.rs`: pure decisions. Given run names with their state (complete, failed, incomplete) and, for local runs, whether the run is complete on the remote, it returns the runs to delete. No I/O, so unit tests cover every rule in the specs.
- `rclone.rs`: builds and runs `rclone` commands (copy, copyto, check, lsf, purge), shows their stderr indented under the current step, and maps "not found on PATH" to the spec's error. It owns the remote path join (`<backup_remote>` + `/` + `<host>`).
- `remote.rs`: `holo backup upload`, `download` and `ls --remote`, the "upload what is missing" loop, and remote retention. `create` calls it after the run is published.
- `schedule.rs`: `holo backup schedule`: renders the two unit files (pure functions, unit-tested), writes them, and runs `systemctl --user` and `loginctl`.
- `manifest.rs`: the host-name logic moves into a `host_name(config)` function that the manifest and `remote.rs` share, so both name the same folder.
- `lib.rs`: the new subcommands and `ls --remote [--host]`.
- `crates/holo-config/src/key.rs`: `BackupRemote`, `BackupKeepLocal`, `BackupKeepRemote`, with validation and defaults.

### Order at the end of `holo backup create`

Publish the run, then upload every missing run oldest first, then remote retention, then local retention. Local retention runs last so that it sees which runs reached the remote in this same command. Each phase records failures and goes on. The exit code is 1 when the run, an upload, or a deletion failed. All of this happens inside the backup lock and the interrupt scope of the run, so a signal stops after the current rclone command, which runs in its own process group and receives the signal as Docker commands do.

### A run is on the remote when its `manifest.toml` is

Uploading archives first and the manifest last gives a commit marker that works on every provider. The alternative, upload to `<run>.partial` and then `rclone moveto`, needs a server-side directory move, which S3-like providers do as copy and delete: slow, and not atomic. Listing uses `rclone lsf -R --files-only --include '/*/manifest.toml' <host folder>` for the complete runs, and `rclone lsf --dirs-only` for every run folder. `rclone check --one-way` after the upload compares sizes and the hashes the provider supports. On a `crypt` remote it falls back to sizes, which rclone reports and holo accepts.

### Retention rules

Local: sort complete runs by name (the name is the UTC start time, so name order is time order). Take the newest `backup_keep_local`. Everything strictly older than the oldest kept run is a candidate: complete, failed, and `.partial` folders whose names parse as run times. While a remote is set, drop every candidate that is not complete on the remote. Remote: the same, with `backup_keep_remote` and without the remote check. Only names that `manifest::is_timestamp` accepts are ever touched. A downloaded old run is older than the kept runs and is removed by the next `create`. The docs say so, and say to restore it before then.

### Deleting a local run

`fs::remove_dir_all` on the run folder. Archives are mode 0600 files owned by the user, because the helper writes the stream through holo on the host. A failure warns and continues, as the spec says.

### Schedule files

The timer for daily is `OnCalendar=*-*-* HH:MM:00`, and for weekly `OnCalendar=<Day> *-*-* HH:MM:00`. A ` <timezone>` suffix is added when the `timezone` preference is set; systemd accepts a time zone name in calendar specs. `Persistent=true`, and `Unit=holo-backup.service`. The service has `Type=oneshot`, `ExecStart=<current_exe> backup create`, `Environment=PATH=<PATH>`, and `Environment=HOLO_CONFIG=<path>` only when set. holo quotes values with systemd's rules, and refuses a PATH or path that holds a newline. `std::env::current_exe()` gives an absolute path. `holo update` replaces the binary in place, so the path stays valid. The files are written atomically through a temporary file, and holo checks the generated header before it replaces or removes a file.

`holo backup schedule` (show) reads the schedule back from the timer file's `OnCalendar` line, and next and last from `systemctl --user show holo-backup.timer --property=NextElapseUSecRealtime` and `systemctl --user show holo-backup.service --property=ExecMainStartTimestamp,Result`, printing `-` for empty values. It does not take the backup lock.

### Secrets

holo passes rclone only paths and remote names, never credentials. rclone reads its own `rclone.conf`. holo never runs `rclone config` and never prints its output. The `holo env` variables are not exported to rclone; rclone gets holo's own environment, so `RCLONE_*` variables that the user sets reach it. The unit file holds `PATH` and `HOLO_CONFIG` only, never a `holo env` value. rclone's stderr is shown as it is: rclone does not print credentials, and holo passes `--log-level NOTICE` so that only notices and errors show at holo's default level, and `--log-level INFO` with `-v`.

### Complexity

Each phase is a function that returns its list of failures, and `create` folds them into the exit code, so every function stays below the cognitive complexity limit of 10.

## Risks / Trade-offs

- [Upload keeps failing, so local runs pile up and fill the disk] → holo warns on every run with the count of runs it kept and the command to fix it. The scheduled run exits with 1, so `holo backup schedule` shows `failed`. Deleting the only copy would be worse.
- [The user moves the holo binary after scheduling] → the service then fails, and `holo backup schedule` shows the failure. The docs say to run `holo backup schedule daily` again after a move.
- [Two hosts with the same host name share a remote] → they would prune each other's runs. The docs say to set `hostname` on each host. holo does not detect it; that would need a second machine (out of scope).
- [Large first upload takes hours] → the run holds the backup lock for that time, and a scheduled run during it fails at once. That is acceptable for daily or weekly schedules. rclone resumes nothing across runs, but a later run skips files that are already there with the same size and hash, because `rclone copy` skips them.
- [`loginctl enable-linger` needs root on some hosts] → holo warns with the sudo command and still sets the schedule.
- [systemd missing (containers, WSL without systemd)] → `holo backup schedule` fails with a clear error. Backups by hand and uploads still work.

## Migration Plan

No stack changes. On the first `holo backup create` after the update, local retention removes all but the two newest complete runs. docs/upgrade-notes.md says so before the release, with `holo config set backup_keep_local <n>` to keep more. Rollback: an older holo rejects unknown keys in the config file, so the upgrade note says to `holo config unset` the three keys and run `holo backup schedule off` before going back to an older holo.

## Open Questions

None that change the specs. Default counts (2 local, 14 remote) can be tuned later without a design change.
