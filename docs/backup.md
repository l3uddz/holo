# Backup and restore

This page helps you back up a host and check that a backup is intact.
It also helps you restore a backup on the same host or on a new host. For
other terms, see [Words holo uses](README.md#words-holo-uses).

A backup run is one folder that `holo backup create` writes. It holds the
configuration, the stacks, and the app data of the apps that it covers. An
app is one service with its data in `<data_dir>/<name>`.

Run these commands with the [static release binary][install]
and a local Docker daemon (background service). holo reads and writes app
files in a helper container. That container runs the same binary as root,
so that it can read and write files that belong to other users.

[install]: getting-started.md#install-holo

## Back up and restore

```sh
holo backup create --dry-run
holo backup create
holo backup create media/plex --exclude '/cache/'
holo backup ls
holo backup show latest
holo backup verify latest
holo backup rm 20261201T030000Z
holo restore latest media/plex --dry-run
holo restore latest media/plex
```

The example address assumes a registered stack named `media` with a service
named `plex`. You can use the service name alone when it identifies the
app.

- Use a real folder at `<data_dir>/<name>` for each app.
- Keep each app data folder separate from all registered stack folders.
  Backup and restore refuse a folder that matches, is inside, or contains a stack folder.
- Without an address, a backup covers the apps in every registered stack.
  It includes disabled services when they have a data folder.
- Use a service folder name of up to 228 bytes, with no colon and no
  control characters. The byte limit leaves room for the suffix of a
  restore folder. Docker uses a colon to separate the parts of a bind
  mount (a host folder that a container can see).
- If a name breaks this rule, a backup without addresses warns and skips its
  app data. It still saves the service files with the stack. If you name
  that app in a backup or restore, holo reports the error.
- holo warns about named volumes, and about bind sources under `data_dir`
  that lie outside the app folders. They are not in the backup.
- holo notes the folders in `data_dir` that belong to no registered
  service, and a service that has no data folder. They are not in the
  backup.
- `--dry-run` shows the backup plan without writing a backup run.
- holo reads the backup labels of each stack without changing the stack's
  generated Compose files.

At the default log level, holo shows progress during a long step. The
line shows the bytes handled, the speed, and the total and time left
when holo can work them out. On a terminal, holo updates one line for the
oldest step still running and shows its name when steps overlap.
The name drops as soon as only one step is running. holo shows the time
left once its speed covers at least three seconds and at least one whole
second remains.

While holo archives an app, it counts the compressed bytes it writes.
The size of that app's archive in the newest healthy run for this host gives
an estimate. When `backup_dir` holds no healthy local run for this host,
holo reads the cached estimate from `backup-last-run.toml` if present.
A `~` marks this estimate, as in `12.4 GiB of ~38.2 GiB`. Once the bytes
written pass the estimate, holo shows the bytes written and the speed.

While holo extracts an app during a restore, it counts the bytes it reads
from the archive. The total comes from the manifest, which lists the
archives in the run.

holo reports each finished app archive as `✓ archived <app> (<size>)`.
A backup ends with `✓ backup run <time>`. If an app failed, holo warns
`app <name> failed`, backs up the other apps, ends with
`backup run <time> finished with failures`, and exits with 1.

## Backup runs

The default folder for runs is `$HOME/holo-backups`. Set `backup_dir` to use
another folder. Keep it outside `data_dir`, the registered stacks and the
folder of the configuration file.

```text
<backup_dir>/<YYYYMMDDTHHMMSSZ>/
  manifest.toml
  holo.tar.zst
  apps/
    plex.tar.zst
```

- The name of a run is its start time in UTC.
- `manifest.toml` lists the files, modes, hashes and failures.
- `holo.tar.zst` holds the configuration, any key settings from `env.toml`,
  and every registered stack. It includes the local Compose overrides, and
  leaves out the generated `.compose.auto*.yml` files and their former names
  in the stack root.
  holo reports stack files that it cannot read in the manifest. A name
  that is not UTF-8 shows `�` there in place of each invalid byte.
- Each run holds a full copy of the apps that it covers.

Run folders use mode 0700, and their files use mode 0600. Keep copies
private, because they contain secrets.

`holo backup ls` shows the runs, newest first, in aligned columns. Each
line starts with the run name, which is the time the run started in UTC,
and how long ago that was. Then come the state, the number of apps, the size
and the modes. The last line shows how many runs there are and the space
they use:

```text
20261202T030000Z (5h ago)  complete  3 apps  1.7 GiB  snapshot
20261201T030000Z (1d ago)  complete  3 apps  1.6 GiB  snapshot
total  2 runs  3.3 GiB
```

If holo cannot read a run, it warns and leaves that run out of the list and
the total.

An interrupted run has a `.partial` suffix. `latest` selects the newest finished run, which can contain failed
apps.

`holo backup show` prints the manifest details of a finished run: its time,
state, host, holo version, paths, stacks, total size, every archive's
status, mode, size and file count, plus any errors, warnings, exclusion
rules, and skipped files. It defaults to `latest`, takes no backup lock,
and refuses `.partial` runs.

`holo backup verify` compares the hash of each archive with the manifest,
and reads every archive to its end.

`holo backup rm <run>` removes one local run folder (`YYYYMMDDTHHMMSSZ` or
`YYYYMMDDTHHMMSSZ.partial`) from `backup_dir` while holding the backup
lock. It refuses `latest`, paths outside `backup_dir`, and symbolic links,
and leaves any remote copy on `backup_remote` untouched.

## Keep the newest runs

After it writes a run, holo keeps the newest healthy run by default. A
healthy run has every archive marked complete in its manifest. A run of
one app counts the same as a full run.

holo removes the old run only after the new run is complete. With the
default `backup_keep_local` of `1`, `backup_dir` needs room for two runs
while a backup runs. If you copy runs to a remote, you can set
`backup_keep_local` to `0` so `backup_dir` needs room for only one run at a
time.

Before holo writes a run or stops any containers, it checks the free space
in `backup_dir`. It uses this host's newest healthy run in `backup_dir` to
estimate the space for `holo.tar.zst` and any selected app archives in that
run. If `backup_dir` has no healthy local run for this host, holo falls back
to `backup-last-run.toml` next to `config.toml` without calling `rclone`.
If holo has no earlier archive to estimate from, it uses zero for the check
below. A dry run shows the estimate next to the free space when holo has
one.
If the estimate exceeds the free space, the dry run warns that the real
run will fail. The warning includes both sizes, and the preview ends there,
before it lists container stops or the runs it would remove.

To leave free space for apps, set a minimum before you run a backup.

```sh
holo config set backup_min_free 100G
```

holo subtracts the estimated run size from the free space. If the space left
would be less than the minimum, holo skips the backup. If it would equal the
minimum, the backup runs. The estimate comes from an earlier run, so a new
run can use more than the estimate. A dry run shows the space left after the
run when the minimum is above zero and there is an estimate that fits.
If the backup would skip, the dry run warns and lists no stops, uploads or
removals.
Use `0` or unset `backup_min_free` to turn off the minimum.

To keep more healthy runs on this host, set `backup_keep_local`:

```sh
holo config set backup_keep_local 5
```

holo keeps all runs and `.partial` folders newer than the oldest healthy
run it keeps. It removes older run folders and reports each removal. If
there are fewer healthy runs than the count you set, holo keeps all of them.
If a removal fails, holo warns and exits with 1 after trying the other
removals.

If you use `backup_remote` and want `backup_dir` to hold only one run while
a backup stages, set `backup_keep_local` to `0`:

```sh
holo config set backup_remote holo_backup:
holo config set backup_keep_local 0
```

- `holo backup create` (including `--dry-run`) requires `backup_remote` when
  `backup_keep_local` is `0`. If `backup_remote` is unset, holo stops before
  it stops containers, writes a run, or removes any run.
- holo writes the local run first, uploads it, and verifies the remote copy
  (the contents of every archive and the remote `manifest.toml`). Only after verification succeeds does holo remove the local run
  (and any older uploaded local runs or older `.partial` folders).
- If the upload or post-upload check fails (such as a Google Drive daily
  upload limit), holo keeps the local run in `backup_dir` and warns you to
  run `holo backup upload` when the remote works. `holo backup upload`
  removes the local copy once upload and verification succeed.
- If an archive fails its check during the upload, holo keeps every un-uploaded local
  run, including older healthy runs, and deletes only runs already confirmed
  on the remote.
- While `backup_keep_local` is `0`, holo saves non-secret size and app/stack
  metadata from the newest healthy run in `backup-last-run.toml` next to
  `config.toml` (mode 0600). When `backup_dir` is empty, holo uses that file
  for free-space checks, `backup_min_free`, `--dry-run` estimates, archive
  progress totals, and the missing-app-data check. A healthy local run in
  `backup_dir` always takes precedence over the cache. Remove
  `backup-last-run.toml` to clear a stale cache (for example, if you wipe
  all app data on purpose or switch back to `backup_keep_local` of `1` or
  more).

Use `holo backup create --dry-run` to see which folders a healthy new run
can remove. If `backup_remote` is set, the preview lists the local folders
that holo can remove after it lists the remote and completes the uploads.
When `backup_keep_local` is `0`, a healthy preview also reports that the new
run will be removed locally after the remote listing and verified upload
succeed. The preview uses only the local runs to make this list and runs no
rclone command.

If you no longer need a run whose manifest names another host,
remove its folder by hand. holo keeps it and reports its host.

## Copy runs to another place

A remote is a storage location that rclone can reach, such as Google
Drive. Install rclone and run `rclone config` as the user who runs holo.
Follow the Google Drive setup and name the remote `holo_backup`. See
[Google Drive configuration](https://rclone.org/drive/#configuration).

```sh
holo config set backup_remote holo_backup:
holo backup create
```

Any rclone remote works, such as S3 or another object store, SFTP, an SMB
network share, or a folder that is mounted on the host. For a mounted
folder, create an rclone `alias` remote that points at it. See
[rclone storage systems](https://rclone.org/overview/).

Google Drive lets each account upload about 750 GB a day. When a Drive
remote reaches that limit, holo stops the upload at once and keeps the
run on this host. The next backup, or `holo backup upload`, uploads it
later. holo sets `RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=true` for this, and
other remote types ignore it. To let rclone keep retrying instead, set
`RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=false` in the environment of holo.
When holo runs rclone, it clears `RCLONE_*` variables that filter, skip,
redirect, or reroute files or logs (such as `RCLONE_EXCLUDE`,
`RCLONE_MAX_SIZE`, `RCLONE_LOG_FILE`, `RCLONE_SYSLOG`,
`RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`,
`RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, and `RCLONE_NO_CHECK_DEST`), and
keeps backend settings such as `RCLONE_CONFIG`.

rclone sends each file to Google Drive one chunk at a time and waits for a
reply after each chunk. Its default chunk of 8 MiB makes large archives
slow, so holo uploads with chunks of 128 MiB. rclone keeps one chunk in
memory for each file it uploads, and uploads up to four files at once by
default, so an upload can use 512 MiB. On a host with little memory, set a
smaller power of two. Open the file that `rclone config file` names, and add
`chunk_size` to the Drive remote:

```ini
[holo_backup]
type = drive
chunk_size = 32M
```

Keep the other lines of the remote. If you use a `crypt` remote, change the
Drive remote under it. When any Drive remote in that file has a
`chunk_size`, or `RCLONE_DRIVE_CHUNK_SIZE` is set in the environment of
holo, holo does not set its own.

holo copies runs into the host's folder on the remote. If you want to use
a subfolder, set `backup_remote` to a value such as `holo_backup:servers`.
If several hosts share a remote, set a different `hostname` on each host.

If you want to encrypt the copies, set `backup_remote` to an rclone
`crypt` remote. rclone encrypts files before it sends them. See
[rclone crypt](https://rclone.org/crypt/).

After each upload, holo compares the remote copy with the local run. If the
remote has an MD5 for each file, as Google Drive does, holo compares it with
the MD5 of the local archive. holo computes that during the upload, so it
does not read the archives again. On a remote with other hashes, it uses
`rclone check`, which reads the local archives again. On a `crypt` remote it
uses `rclone cryptcheck`, which needs a remote with hashes under the `crypt`
remote. If rclone can compare only sizes, holo
warns once. This also happens on a remote that lists a hash but has none
for some files, such as a Swift object above its 5 GiB chunk size.

holo keeps the newest 14 healthy runs and all newer runs on the remote by
default. Use `holo config set backup_keep_remote <count>` to change the
count. When an upload fails, holo keeps the local runs that still belong
on the remote and tries again after the next backup. If an upload or
removal fails, the command exits with 1 after it tries the other runs.

During each upload, holo checks every archive of the run against the
SHA-256 in its manifest. If an archive changed since the backup, holo stops
the upload and removes what it copied. The run does not count as uploaded,
so it never replaces an older good run on the remote. If an earlier upload
of the run stopped part way, holo checks the archives before it copies
more, so a damaged archive never replaces a good one on the remote.

To retry uploads without writing a new run, use `holo backup upload`.
It also removes old runs under the same rules as `holo backup create`.

```sh
holo backup upload
holo backup ls --remote
holo backup ls --remote --host old-host
```

The remote list shows each run's name, age and size, and marks it
`uploaded` or `incomplete`. Its last line shows the total size on the remote. An incomplete remote run has no manifest. Use `--host`
to list runs in another host's folder on the same remote.

To see the local runs and the remote runs in one list, use `--all`:

```sh
holo backup ls --all
```

```text
20261202T030000Z (5h ago)  local         complete  3 apps  1.7 GiB  snapshot
20261201T030000Z (1d ago)  local+remote  complete  3 apps  1.6 GiB  snapshot
20261130T030000Z (2d ago)  remote        uploaded  -       1.6 GiB  -
total  3 runs  4.9 GiB
```

Each run gets one line. The word after the age says where the run is:
`local`, `remote`, or `local+remote` for a run in both places. A run with a
local copy shows the fields of `holo backup ls`. If the remote copy of such a
run has no manifest, the place is `local+remote(incomplete)`. When
`backup_dir` holds both `<run>` and `<run>.partial` with the same time,
holo lists both as separate lines. The remote half
lists only this host's folder, so you can't combine `--all` with `--remote`
or `--host`. The local half lists every run in `backup_dir`, as
`holo backup ls` does, including a run that you downloaded from another
host.

During a long upload or download, rclone reports byte counts once a second.
holo uses them to show progress.

If rclone fails, holo reports the first error message. That message usually
names the cause. At the default log level, if rclone logs more errors, holo
suggests `-v`. With `-v`, holo shows the diagnostic messages as they arrive.

## Restore a run from the remote

Choose an uploaded run from the remote list. To copy the newest uploaded
run, use `latest`. If `backup_keep_local` is `0` and `backup_dir` is empty,
run `holo backup download latest` before `holo restore latest`. If the run
belongs to another host, pass `--host`.
holo reads the run's manifest first. With `latest`, holo skips a run whose
manifest it cannot read, warns, and takes the next older one.

```sh
holo backup ls --remote --host old-host
holo backup download 20261201T030000Z --host old-host
holo restore 20261201T030000Z --dry-run
holo restore 20261201T030000Z
```

holo downloads the run to `backup_dir`, checks that the downloaded manifest
belongs to the requested host, and checks each archive that the
manifest marks complete. The checks show paths inside the run, such as
`apps/plex.tar.zst`. If you interrupt holo during the checks, it stops
promptly, leaves `<run>.partial` unpublished, and exits with 130. holo reports the download when the checks pass.
If the download fails, holo leaves a `.partial` folder. Remove that folder
before you download the same run again.

If you download an old run of this host outside the local limit, restore
it before the next `holo backup create`. Retention removes that run. holo
keeps runs whose manifests name another host.

## Back up on a schedule

Use a systemd user session to run backups daily or weekly. A systemd user
timer starts a command at a set time. Use one of these commands to set
the timer.

```sh
holo backup schedule daily
holo backup schedule weekly --day sat --at 02:30
holo backup schedule show
holo backup schedule off
```

The default time is 03:00. For a weekly schedule, the default day is
`sun`. If the `timezone` preference is set, the timer uses that time zone.
Otherwise, it uses the host's local time. If you set a schedule again,
it replaces the previous schedule.

The timer starts a backup of all apps. The run uses the usual
upload and retention rules. If another command holds the backup lock,
the run fails. The timer tries again at the next scheduled time.

holo tries to enable lingering so the timer runs after you log out. If
that fails, follow the command in the warning. Use `holo backup schedule show`
to see the next run time, the result of the last run, and the notification
preference. To read a scheduled run's log, use
`journalctl --user -u holo-backup`. The journal
shows one progress line for each long step every 30 seconds and includes
the name of each step when steps overlap.

If you move the holo binary, set the schedule again from the new location.
The timer's service stores the path to the binary.

The service gets only `PATH` and `HOLO_CONFIG` from the shell where you set
the schedule. If rclone or Docker needs another variable, such as
`RCLONE_CONFIG` or `DOCKER_HOST`, keep it in that tool's own configuration
file instead. A scheduled run does not see variables of your shell.

### Get backup notifications

Pushover sends messages to your devices. On the host that runs backups,
enter your Pushover application token and user key when holo asks for them.

```sh
holo env set PUSHOVER_APP_TOKEN
holo env set PUSHOVER_USER_KEY
holo config set backup_notify pushover
holo backup schedule daily
```

If you use a weekly schedule, run `holo backup schedule weekly` with your
usual day and time. When holo installs the timer, it sends a test message
and says `sent a Pushover test notification`.
Use `holo backup schedule show` to see `notify: pushover`.

Like other `holo env` variables, the credentials sit in `env.toml`, go into
the configuration archive, and reach stacks and plugins. Manual backups
send no messages.

The start message names the host, the run time, and the apps. The end
message gives one fact per line, each with a bold label:

```text
Run 2026-12-03 06:00 UTC, took 21s
Apps 2, 77.0 MiB
• app1 77.0 MiB
• app2 3.0 KiB
Remote uploaded
Cleanup removed 1 local run
Free in backup_dir 59.2 GiB
```

The title shows the result, such as `Backup finished on <host>`. The apps
come largest first. If the message would grow past Pushover's limit of
1,024 characters, it shows the largest apps that fit and then `• … <N>
more apps`, and keeps every labelled line. A `Failed` line lists any app
failures. `(restart)` after an app means that holo could not start its
containers again: they stay stopped until you fix the Docker error and run
a backup or restore, as in [If something goes
wrong](#if-something-goes-wrong). The `Remote` line also counts older runs
still waiting for upload. The `Cleanup` line appears only when holo
removed runs. When `backup_keep_local` is `0` and holo removes the local
copy of the new run after upload, the `Cleanup` line says
`removed local copy after upload` (or
`removed local copy and <N> older local run(s)` when older local runs were
also removed). An interrupted run reports whether holo saved it. If
`backup_min_free` skips a scheduled run, Pushover shows `skipped` and
lists the free space and the minimum. When holo has an estimate, it also
lists the estimated run size and the space left after the run. `holo
backup schedule show` reports the run as `failed`.

To turn off notifications, run `holo config unset backup_notify`.

## Backup modes

holo backs up each app in one of three modes:

- Snapshot: holo makes one read-only btrfs snapshot of `data_dir`, and reads
  the apps from it. The containers keep running.
- Stop per app: holo stops the containers of one app, reads its folder, and
  starts them again.
- Live: holo reads the folders while the containers run.

### Snapshot mode

A snapshot records a filesystem at one moment. A btrfs snapshot captures the
disk state as if power cut out at that moment. A database can use its
journal to recover when it starts from that state.

On a new server, [Set up a host](host-setup.md#make-opt-a-btrfs-filesystem)
makes `/opt` a btrfs filesystem with the right mount options, and you can
skip these steps. To use snapshots on a host that you already have, do
these steps:

1. Install `btrfs-progs` on the host.
2. Make `data_dir` a btrfs subvolume (a folder that btrfs can snapshot on
   its own) that your user owns. For example, if `/srv/storage` is a btrfs
   mount and `/srv/storage/apps` is a new path:

   ```sh
   sudo btrfs subvolume create /srv/storage/apps
   sudo chown "$(id -u):$(id -g)" /srv/storage/apps
   ```

3. If you already have app data, stop those apps. Then move their data into
   the subvolume.
4. Set the path in holo:

   ```sh
   holo config set data_dir /srv/storage/apps
   ```

5. Edit the entry for the btrfs filesystem in `/etc/fstab`. Add
   `user_subvol_rm_allowed` to its options, and keep your other mount
   options. This example uses a filesystem labeled `example-data`:

   ```fstab
   LABEL=example-data /srv/storage btrfs defaults,user_subvol_rm_allowed 0 0
   ```

6. Reboot to apply the mount options.
7. Run `holo backup create --dry-run` to see whether holo can use a
   snapshot.

See the [btrfs mount options](https://btrfs.readthedocs.io/en/latest/ch-mount-options.html).

When the host supports snapshots, holo makes one read-only snapshot, and
uses it for the apps that it contains. For folders marked `nodatacow` (`+C`)
via `holo.btrfs.nocow`, blocks written while the temporary snapshot exists do
a one-time copy-on-write; once holo deletes the snapshot, unshared extents
return to in-place `nodatacow` writes. Apps on separate mounts or
subvolumes and apps that contain a mount use stop-per-app mode. holo saves
each mount point inside an app as an empty folder. To back up an app with a subvolume
deeper inside its folder, exclude the subvolume with a [backup rule](#backup-rules).
holo saves the excluded folder empty. If the snapshot shows an empty
subvolume folder that you have not excluded, holo fails that app. The
error names the folder, such as `/srv/storage/apps/plex/cache is a nested subvolume`, and
says to exclude it with a backup rule or `--exclude`. If holo cannot use a snapshot, it reports the reason and stops
containers for each app.

Before backup and restore, holo removes stale snapshots in `data_dir`. It
stops if that cleanup fails. A dry run reports stale snapshots and leaves
them in place.

### Stop-per-app mode

holo stops the containers that have a writable bind mount into the app
folder.

Some containers share the network of another container, the provider.
holo stops those containers first. It starts them again after the provider.
If a container that holo must stop runs with `--rm` or is paused, holo
fails the app before it stops any of its containers. Docker resumes a
paused container to stop it, and holo could not pause it again.

If a container has a writable bind of all of `data_dir` or a parent
folder, holo warns once and keeps it running for apps where it has no
writable bind inside the app folder. A read-only broad bind gives no
warning. If the container has a writable bind into the app folder, holo
follows the usual stop rules for that app.

### Live mode

Use `--live` to read the app folders while the containers run. A live backup
can contain files from different moments.

## Backup rules

Put `backup.toml` next to the `compose.yml` of an app to set its rules:

```toml
skip = false
exclude = ["/cache/", "*.tmp", "logs/**/debug.log"]
```

You can also set these labels on a Compose service that binds an app folder
with a supported name:

```yaml
labels:
  holo.backup.skip: "false"
  holo.backup.exclude: |
    /cache/
    *.tmp
  holo.backup.stop: "false"
```

Write `$$` for a literal `$` in a label, as in every Compose value. holo
reads the label as the container gets it, so `/$$RECYCLE.BIN/` excludes
`/$RECYCLE.BIN/`.

holo reads labels from every Compose profile and retries with only the
active profiles if Compose cannot read them all.

- If a service binds the folders of more than one app, its labels
  `holo.backup.skip` and `holo.backup.exclude` count for the app of the same
  stack that has the name of the service. If there is none, holo warns and
  ignores both labels. Use `backup.toml` for that app.
- The file and the labels can set `skip` to true. An app address on the
  command line overrides that choice.
- Use `holo.backup.stop: "false"` to keep a container running during a
  backup. A restore stops containers that bind the app data, even when they
  have that label.
- Disabled services use their `backup.toml`, not the Compose labels.

Use `--exclude` more than once to add patterns for one run. Patterns use
`.gitignore` syntax, relative to the app folder:

- A name without a slash matches at any depth.
- A leading slash starts at the app folder.
- A trailing slash matches a folder.
- `**` matches across folders.
- `!` keeps a path that an earlier pattern excludes.

An excluded folder stays in the archive as an empty folder. So `!` cannot
keep a file inside it.

holo masks stored `holo env` values in the preview and debug log. The
manifest keeps the full patterns. If holo cannot parse a pattern, the
error names the source and the pattern number so you can find it.

## Restore on a new host

1. Copy a finished run to the new host.
2. Install holo and Docker.
3. Restore the run. If the run folder is outside the `backup_dir` of the new
   host, give its path:

   ```sh
   holo restore /srv/backups/20261130T010000Z --dry-run
   holo restore /srv/backups/20261130T010000Z
   holo config
   ```

4. Review the restored host preferences. holo notes this too. When they
   match the new host, run `holo docker up` to deploy the stacks. holo
   starts no stack by itself after it restores the configuration.

With no app addresses, restore writes the configuration and stacks first,
then restores the app data.

- Use `--config` for the configuration and stacks alone, or `--apps` for the
  app data alone. An address also restores only app data, so
  `holo restore latest media/plex` and `holo restore latest media/plex --apps`
  do the same.
- When the original stack was under the default `stacks_dir`, holo can map
  it to the new home folder.
- A full restore uses `data_dir` from the restored configuration. If you
  need another path on the new host, set `HOLO_DATA_DIR` for the command.
- If the containers use other IDs than your user, set the target `uid` and
  `gid` before you restore. Restore maps the recorded IDs to the target IDs,
  and keeps root and other owners.
- Extended attributes store extra information about a file. Backup warns
  and skips an attribute if its name contains `=` or a line feed. Restore skips
  those with names that start with `security.`, except `security.capability`.
  The target host can apply its own SELinux labels.
- When restoring an app onto btrfs, holo reads `holo.btrfs.nocow` from the
  active (or freshly restored) configuration and marks declared directories
  `+C` as they are unpacked (skipping `btrfs.*` extended attributes under
  marked paths), so restored database files keep `nodatacow` without creating
  absent folders or altering archived links.

## Replace files that exist

If a configuration file or stack folder differs, restore stops during its
checks. To keep the existing copy under a `.replaced-<time>` name and
install the archived copy, pass `--overwrite-config`.

An app restore keeps the previous app folder as `.<name>.replaced-<time>`,
and notes `old data is in <path>`. To delete it after the containers
restart, pass `--discard-old`.

A restore stops the containers of the app, and starts them again after it.
If no container of an app ran, holo starts nothing. Then it says which
stacks to start, as in ``run `holo docker up media` to start plex``.

Each restore lists the folders that earlier restores left in `data_dir`:

- `.<name>.replaced-<time>` holds the old data of an earlier restore.
  Remove it when you no longer need it.
- `.<name>.nocow-old-<time>` holds old copy-on-write data from an earlier
  `holo system btrfs nocow --keep-old` or failed migration. Remove it (with
  `sudo` if created by the helper) when you no longer need it.
- A folder with `.restore-` in its name is left from an interrupted restore.
  It holds an unfinished copy, or your old data if the restore stopped at
  its last step. Check it before you remove it.

## If something goes wrong

- If holo reports `backup_dir has <free> free, and the new run needs about <estimate>`,
  free space or set `backup_dir` to a larger disk. holo stops before it writes
  the run or stops any containers.
- If holo reports `skipped the backup`, free space or lower `backup_min_free`.
  holo reports the free space and the minimum. When it has an estimate,
  it also reports the estimated run size and the space left after the run.
  It exits with 1 before stopping containers, writing, uploading or removing
  a run.
- If holo reports that a folder is inside a run folder of `backup_dir`,
  move that folder or change `backup_dir`. holo removes old run folders.
- If holo reports that an app data folder overlaps a stack, set `data_dir`
  to a folder outside the stacks. Move the app data there.
- If restoring an app would replace the active configuration, keep the
  configuration file, `env.toml`, `backup-last-run.toml`, locks and
  recovery journal outside that app folder. Check both the links and their
  targets, then preview again.
- If holo reports that a registered folder is not a stack, mount its
  filesystem if it is missing. If you no longer use the stack, remove it
  from the registry with `holo stack rm <name>`.
- If holo reports `cannot check the services of stack folder`, give the user
  that runs holo access to each folder in the stack, or move the unreadable
  folder out of the stack.
- If holo reports a link to a missing target in a stack folder, mount the
  filesystem that holds the target. If you no longer need the link, remove it.
  The failed backup keeps earlier runs.
- If holo reports that one registered stack is inside another, move the
  inner stack outside the outer stack. If you no longer use the inner stack,
  run `holo stack rm <name>` with its name. The failed backup keeps earlier runs.
- If holo reports `no app has a data folder in data_dir`, mount the
  filesystem that holds the data. If the data is gone for good, create the
  app folders again. `holo docker up` creates them for enabled services. If
  `backup_keep_local` is `0` and `backup_dir` is empty, holo reads the
  earlier run from `backup-last-run.toml` next to `config.toml`; remove that
  file to clear the cached check. The failed backup keeps the earlier run.
- If the configuration file is missing and the newest healthy local run for
  this host recorded registered stacks, holo stops the backup. It keeps the
  earlier run. If the folder is on another filesystem, mount that filesystem.
  To restore the file, run `holo restore <time> --config` with the time that
  holo reports. If you removed it on purpose, use `holo config set` or
  `holo stack add` to write a new file. Then run the backup again.
  holo looks for that earlier run only in `backup_dir` (not in
  `backup-last-run.toml`) and under the host name that apply without the
  file. If `backup_keep_local` is `0` and `backup_dir` is empty, or if you
  set `backup_dir` or `hostname` only in the file, holo finds no local run
  there. It then writes a new run in the default folder. To get the file
  back from a remote in that case, download a run with `holo backup download`
  first, or run `holo restore <run folder> --config` with the path of an
  earlier local run.
- If a run has failed apps, a whole restore or `--apps` skips their
  archives. It warns about each one, restores the rest, and exits with 1. If
  you name a failed app, the restore stops during its checks.
- If restore stops because a configuration file or stack folder differs,
  see [Replace files that exist](#replace-files-that-exist).
- If holo reports `is removed when it stops (--rm)`, wait until the named
  container ends or stop it yourself. Then run the backup or restore again.
- If holo reports `is paused`, unpause the named container or stop it
  yourself. Then run the backup or restore again.
- If holo stops because of an interrupt, it starts the containers that it
  stopped. It reports any other error before it exits. After one signal,
  a manual command or a scheduled backup exits with 130. Signals that the
  parent already ignores, such as `SIGHUP` under `nohup`, stay ignored. If a
  second signal arrives while cleanup or `rclone` is still running, holo
  force-stops active helpers and `rclone`, keeps `backup-stopped`, prints a
  hint to rerun `holo backup create` or `holo restore` if stopped containers
  remain, and exits at once with 130.
  If something kills holo while it has containers stopped, the next backup
  or restore starts them first. A backup does this before it reads
  `backup_dir`. holo notes `recovering containers for <app>`. If Docker
  cannot start one, holo stops and names the file `backup-stopped` next to
  the configuration file. Fix the Docker error. Then run the command again.
- If a backup or restore fails because another command holds the backup lock,
  wait until that command finishes. Then try again.
- If holo cannot use a snapshot, the dry run says why. Compare the host with
  the steps in [Snapshot mode](#snapshot-mode).
- If holo stops because it cannot remove a stale snapshot, remove it with
  the `btrfs` commands that holo prints. Then run the command again.
- If holo warns `<n> local runs are not on the remote yet`, uploads
  failed. It also says how many of them local retention kept from
  deletion. Read the warnings above it. When the remote works, run
  `holo backup upload`.
- If holo warns `upload interrupted; run holo backup upload to finish it`,
  the new backup is already on disk. Run `holo backup upload` to finish the
  upload and apply retention.
- If holo warns that a local archive failed its check, the archive changed
  after the backup, for example through a disk error. holo does not upload
  that run. Until a newer run uploads, local retention counts only runs
  that are on the remote, so it keeps the older runs that it would
  otherwise remove. Run `holo backup verify <run>` to see which archives
  are damaged, and check the disk.
- If holo warns `cannot list backup remote`, check the remote with
  `rclone lsjson --stat <backup_remote>`. holo skips uploads and deletions
  until the listing works.
- If holo says that rclone is missing, install rclone, or run
  `holo config unset backup_remote` to stop the uploads.
- If holo warns `cannot read remote run <name>`, that remote folder has a
  damaged `manifest.toml`. holo never deletes it. Remove the folder with
  `rclone purge` if you do not need it.
- If `holo backup ls --remote` shows a run as `incomplete`, an upload or a
  removal stopped half way. holo finishes a removal on the next upload or
  backup: before it deletes a run, it renames the run's `manifest.toml` to
  `holo-expiring`, deletes the other files, and deletes that file last.
  Later runs finish every folder that still has it. holo removes an
  incomplete upload only right after it stops that upload because an archive
  failed its check. If that removal fails, holo warns and the folder stays.
  Otherwise a later upload of the same local run completes the folder. If you
  do not need the folder, remove it with `rclone purge`.
- If an upload fails on every try with `md5 differ` or `hashes differ`,
  the remote run folder holds an archive with the right size and time but
  other bytes, and rclone does not copy it again. Remove that folder with
  `rclone purge <backup_remote>/<host>/<run>`, then run
  `holo backup upload`.
- If `holo backup schedule` says that holo did not write a unit file,
  another tool owns `holo-backup.service` or `holo-backup.timer`. Move that
  file away. Then set the schedule again.
- If `holo backup schedule` says that scheduled backups need a systemd user
  session, log in to the host as that user, or run the command in a session
  that has `XDG_RUNTIME_DIR` set. On a host without systemd, run
  `holo backup create` from another scheduler.
- If `holo backup schedule show` says an older schedule sends no
  notifications, run the command it shows to keep the same day and time.
- If the test message fails or a scheduled run sends no messages, read the
  warning in the command output or the journal. If a credential is missing,
  store it with `holo env set`. Set the schedule again to send another test.
  A notification failure does not change the result of a backup.
- If `holo backup schedule show` shows `failed`, read the log with
  `journalctl --user -u holo-backup`.
