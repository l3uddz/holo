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

- `retention.rs`: pure decisions. Input: the local runs (name, host from the manifest, healthy or not, `.partial`), the remote runs (name, uploaded or not, healthy or not), the two counts, and the outcome of this command's uploads. Output: the runs to upload, the remote runs to expire, the local folders to delete, and the local runs kept because they are not uploaded. No I/O, so unit tests cover every rule, including two catch-ups in a row.
- `rclone.rs`: builds and runs `rclone` commands (copy, copyto, check, lsf, cat, deletefile, purge) in their own process group, shows their stderr indented under the step, strips the filter variables from their environment, maps exit 3 of `lsf` to "empty", and maps "not found on PATH" to the spec's error. It owns the remote path join.
- `remote.rs`: one upload (copy, size check against a listing, `rclone check`, manifest last), the listing of the host folder, reading remote manifests with `rclone cat`, expiry, and the commands `upload`, `download` and `ls --remote`.
- `schedule.rs`: renders the unit files (pure, unit-tested), checks the calendar, the user bus and the file headers before any change, writes the files, and runs `systemctl --user` and `loginctl`.
- `manifest.rs`: a shared `host_name(config)` for the manifest and the remote folder, with the single-path-component check. A run-directory verifier that `verify.rs` and the download share, so the download can check a `.partial` folder that the public `verify` refuses.
- `signals.rs`: a second kind of tracked child, an rclone process group, which cancellation signals with the same signal and reaps, instead of the `docker kill` used for helpers.
- `lib.rs`: the new subcommands, `ls --remote [--host]`, and `schedule show`.
- `crates/holo-config/src/key.rs`: `BackupKeepLocal` and `BackupKeepRemote` in task 1, `BackupRemote` in task 3.2, together with the code that protects runs that are not uploaded.
- `crates/holo-tui/src/action.rs`: `backup upload` and `backup schedule off` join the confirmation list.

### Order in `holo backup create` and `holo backup upload`

1. Publish the run (create only).
2. With a remote: list the host folder once and read the manifests of uploaded runs that are not local. A listing failure ends the remote work and turns off every deletion in this command.
3. Work out one plan with `retention.rs` from that state: the window, the uploads, the expiries.
4. Upload the planned runs oldest first, and record which succeeded.
5. Work out the window again from the runs that are uploaded now, and expire uploaded runs outside it (manifest first, then purge). A planned upload that failed never pushes an uploaded run out.
6. Local retention from the same plan, with this command's successful uploads counted as uploaded.

One listing for the whole command, and step 5 counting only real uploads, mean that a run step 5 expires is outside the window, so step 6 may delete it locally, nothing uploads it again, and a failed upload never costs an uploaded run. Everything runs inside the backup lock and the interrupt scope. A signal stops the current rclone process group, and no later step runs. The exit code is 1 when the run, an upload, an expiry or a deletion failed, and 130 after a signal.

### What counts as uploaded

The manifest is the commit marker. Before an upload, holo checks the local archives against the sizes in the manifest, and refuses a remote run folder that holds files the local run lacks, so a marker never vouches for another tool's files. holo copies the manifest last, only after two checks: holo's own comparison of file names and sizes from a fresh `lsf` of the run folder, and `rclone check --one-way` for hashes. The own comparison catches files that a filter skipped, also on providers or `crypt` remotes where `rclone check` can only compare sizes. holo does not use `check --download`, which would download every archive again. Expiry deletes the manifest first, so an interrupted purge leaves a folder that counts as not uploaded, which holo then never deletes and which `ls --remote` shows as `incomplete`.

The alternative, uploading to `<run>.partial` and moving the folder, needs a server-side directory move, which S3-like providers do as copy and delete: slow, and not atomic.

### rclone environment

rclone gets holo's environment without these variables, so that a user's shell setting cannot make rclone skip an archive: `RCLONE_INCLUDE`, `RCLONE_INCLUDE_FROM`, `RCLONE_EXCLUDE`, `RCLONE_EXCLUDE_FROM`, `RCLONE_EXCLUDE_IF_PRESENT`, `RCLONE_FILTER`, `RCLONE_FILTER_FROM`, `RCLONE_FILES_FROM`, `RCLONE_FILES_FROM_RAW`, `RCLONE_MIN_SIZE`, `RCLONE_MAX_SIZE`, `RCLONE_MIN_AGE`, `RCLONE_MAX_AGE`, `RCLONE_MAX_DEPTH`, `RCLONE_IGNORE_EXISTING`, `RCLONE_IGNORE_SIZE`, `RCLONE_IGNORE_CHECKSUM`, `RCLONE_SIZE_ONLY`, `RCLONE_MAX_TRANSFER`, `RCLONE_DRY_RUN`, `RCLONE_HASH_FILTER`, `RCLONE_COMPARE_DEST` and `RCLONE_COPY_DEST`. Every other `RCLONE_*` variable, such as backend settings, passes through. The holo size check stays as the second line of defence.

### Retention rules

Names sort as times, because a run's name is its UTC start time. Healthy means every archive complete in the manifest. Local: keep the newest `backup_keep_local` healthy runs and everything newer; older runs and `.partial` folders are candidates. With a remote, a candidate of this host is deleted only when it is uploaded or outside the window. A run whose manifest names another host, such as a download or a run from before a `hostname` change, is never deleted by retention; holo notes it, and the docs say to remove it by hand once it is not needed. Only names that `manifest::is_timestamp` accepts are touched locally, and on the remote only folders with a `manifest.toml` in the folder of this host. The docs say that a run of one app counts as a healthy run, so frequent runs of one app can push the last full run out.

### Downloads

holo creates `<run>.partial` with `mkdir` at mode 0700 and fails when it exists, runs `rclone copy` into it, sets each file to 0600, checks each archive that the manifest marks complete with the shared verifier, and renames the folder with `renameat2(RENAME_NOREPLACE)`, as a run is published now. The folder's mode keeps the files private even while rclone writes them with the umask's mode.

### Schedule files

The timer has `OnCalendar=*-*-* HH:MM:00` for daily and `OnCalendar=<Day> *-*-* HH:MM:00` for weekly, with ` <timezone>` added when the `timezone` preference is set, `Persistent=true`, `Unit=holo-backup.service`, and `[Install]` `WantedBy=timers.target`. `systemd-analyze calendar` checks the calendar first, because `timezone` accepts any text without whitespace. The service has `Type=oneshot`, `ExecStart=<current_exe> backup create`, and `Environment=` lines for `PATH` and `HOLO_CONFIG`, where `HOLO_CONFIG` is the absolute path of the loaded config file. holo quotes each value with double quotes, escapes `\`, `"` and `%` (as `%%`), and refuses newlines. Before writing or removing anything, holo checks the user bus with `systemctl --user show-environment` and checks both file headers, so a failure leaves the old schedule running. The files are written atomically through a temporary file.

`holo backup schedule show` reads the schedule from the timer's `OnCalendar` line, the next run from `systemctl --user show holo-backup.timer --property=NextElapseUSecRealtime`, and the last run from `systemctl --user show holo-backup.service --property=ExecMainStartTimestamp,Result`. It also reads `ActiveState` and `ExecMainExitTimestamp` of the service, because systemd sets `Result=success` when a run starts. It prints `running` while the service is active, `success` or `failed` from `Result` only when an exit time is set, and `-` otherwise. It does not take the backup lock.

### Secrets

holo passes rclone only paths and remote names, never credentials, and never runs `rclone config`. The `holo env` variables are not exported to rclone. The unit files hold `PATH` and `HOLO_CONFIG` only. rclone runs with `--log-level NOTICE`, or `INFO` with `-v`; rclone does not print credentials at these levels.

### Not covered

- A remote that changes an archive but keeps its size, on a provider without hashes. rclone cannot see it without downloading, and holo leaves the provider's integrity to the provider.
- A remote run folder with the same name as a local run but other contents. Only a hand edit of the remote makes that happen.

### Not changed: readers of `backup_dir`

`holo backup verify` takes no lock, so a scheduled run could delete a run while a user verifies it. The verify then fails with a read error, and nothing is lost. A shared lock for readers is not worth its cost for one user on one host (review finding, declined for scope).

### Complexity

Each step is a function that returns its failures, and the command folds them into the exit code, so every function stays below the cognitive complexity limit of 10.

## Risks / Trade-offs

- [Upload keeps failing, so local runs pile up and fill the disk] → holo warns on every run with the count of runs it kept and the command to fix it. The scheduled run exits with 1, so `holo backup schedule` shows `failed`. Deleting the only copy would be worse.
- [The user moves the holo binary after scheduling] → the service then fails, and `holo backup schedule` shows the failure. The docs say to run `holo backup schedule daily` again after a move.
- [Two hosts with the same host name share a remote] → they would prune each other's runs. The docs say to set `hostname` on each host. holo does not detect it; that would need a second machine (out of scope).
- [Large first upload takes hours] → the run holds the backup lock for that time, and a scheduled run during it fails at once. That is acceptable for daily or weekly schedules. A later upload skips files that are already there with the same size and hash, because `rclone copy` skips them.
- [`loginctl enable-linger` needs root on some hosts] → holo warns with the sudo command and still sets the schedule.
- [systemd missing (containers, WSL without systemd)] → `holo backup schedule` fails with a clear error. Backups by hand and uploads still work.

## Migration Plan

No stack changes. On the first `holo backup create` after the update, local retention removes all but the two newest complete runs. docs/upgrade-notes.md says so before the release, with `holo config set backup_keep_local <n>` to keep more. Rollback: an older holo rejects unknown keys in the config file, so the upgrade note says to `holo config unset` the three keys and run `holo backup schedule off` before going back to an older holo.

## Open Questions

None that change the specs. Default counts (2 local, 14 remote) can be tuned later without a design change.
