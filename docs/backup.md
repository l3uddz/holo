# Backup and restore

This page helps you back up a host into an encrypted, deduplicated Restic
repository, check repository integrity, reclaim expired space, and restore on
the same host or on a new host. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A backup run is a set of Restic snapshots written under one UTC timestamp by
`holo backup create`. It holds one `kind:config` snapshot (configuration,
stacks, and `manifest.toml`) and one `kind:app` snapshot for each app it
covers. An app is one service with its data in `<data_dir>/<name>`.

## Requirements

- Install the [static release binary][install] of holo and run a local Docker
  daemon (background service). holo reads and writes app files in a
  `--network none` helper container that mounts holo and `restic`.
- Install a **static** Linux build of `restic` 0.18.0 or newer on `PATH`, for
  example with [mise](host-setup.md#install-the-tools-with-mise):

  ```sh
  mise use -g restic
  restic version
  ```

  holo resolves `mise` shims automatically and refuses dynamic `restic` builds
  before stopping any container.
- Store an encryption password with `holo env`:

  ```sh
  holo env set RESTIC_PASSWORD
  ```

  Keep an offline copy of `RESTIC_PASSWORD` in a password manager or printed
  backup. Every local and remote repository is encrypted with it; without the
  password, nobody can read or restore your backups.
- Install `rclone` on `PATH` if you use `backup_remote`.

[install]: getting-started.md#install-holo

## Back up and restore

```sh
holo backup create --dry-run
holo backup create
holo backup create media/plex --exclude '/cache/'
holo backup ls
holo backup show latest
holo backup verify
holo backup prune --dry-run
holo backup rm 20261201T030000Z
holo restore latest media/plex --dry-run
holo restore latest media/plex
```

The example address assumes a registered stack named `media` with a service
named `plex`. You can use the service name alone when it identifies the app.

- Use a real folder at `<data_dir>/<name>` for each app.
- Keep each app data folder separate from all registered stack folders. Backup
  and restore refuse a folder that matches, is inside, or contains a stack
  folder.
- Without an address, a backup covers the apps in every registered stack. It
  includes disabled services when they have a data folder.
- Use a service folder name of up to 228 bytes, with no colon and no control
  characters. The byte limit leaves room for the suffix of a restore folder.
  Docker uses a colon to separate the parts of a bind mount (a host folder
  that a container can see).
- If a name breaks this rule, a backup without addresses warns and skips its
  app data. It still saves the service files with the stack. If you name that
  app in a backup or restore, holo reports the error.
- holo warns about named volumes, and about bind sources under `data_dir` that
  lie outside the app folders. They are not in the backup.
- holo notes the folders in `data_dir` that belong to no registered service,
  and a service that has no data folder. They are not in the backup.
- `--dry-run` shows the backup plan without initializing a repository, writing
  snapshots, or stopping containers.
- holo reads the backup labels of each stack without changing the stack's
  generated Compose files.

At the default log level, holo shows progress during each app backup and
restore from Restic's JSON status stream. On a terminal, holo updates one line
showing bytes processed, scanned total when known, speed, and estimated time
left.

holo reports each finished app as
`✓ backed up <app> (added <packed>, <total> total)`, the config snapshot as
`✓ backed up the config and stacks`, and the finished run as
`✓ backup run <time>`. If an app failed, holo warns `app <name> failed`,
continues with the other apps, ends with
`backup run <time> finished with failures`, and exits with 1.

## Repositories and runs

holo stores backups in Restic v2 repositories using client-side encryption
(`RESTIC_PASSWORD`), zstd `auto` compression, 64 MiB pack files, and
chunk-level deduplication. Each app backup passes the newest matching snapshot
of that app as `--parent` so unchanged files are not re-read or re-uploaded.

- **Local repository:** `<backup_dir>/repo` (mode `0700`) when
  `backup_keep_local` is at least `1`. The default `backup_dir` is
  `$HOME/holo-backups`. Keep `backup_dir` outside `data_dir`, registered
  stacks, and the configuration folder. Earlier tar run folders in
  `backup_dir` are left untouched.
- **Remote repository:** `<backup_remote>/<host>/repo` via `rclone`.
- **Cache and temporary packs:** stored under `$XDG_CACHE_HOME/holo/restic`
  (or `RESTIC_CACHE_DIR`) and `$XDG_CACHE_HOME/holo/restic-tmp` (falling back
  to `$HOME/.cache/holo/restic-tmp` or the system temp folder), outside
  `backup_dir` and outside RAM-backed `/tmp`. Real locked host-side `restic`
  commands (`create`, `upload`, `prune`, `verify`, `rm`, and `restore`) use
  an ephemeral mode-`0700` subdirectory of `restic-tmp` as `TMPDIR` while
  keeping password files in `$XDG_RUNTIME_DIR` (or the system temp folder)
  outside it. After a real locked backup command (`create`, `upload`, `prune`,
  `verify`, or `rm`) succeeds without interruption, holo runs
  `restic cache --cleanup --no-size` under a non-blocking exclusive
  `.holo-cache.lock` inside the cache directory to remove stale caches and
  abandoned `restic-check-cache-*` folders older than 30 days. Dry runs
  (`--dry-run`) pass `--no-cache` and do not touch the persistent cache,
  `.holo-cache.lock`, or `restic-tmp` (so remote dry runs read metadata
  without the local cache).
- **State file:** `<config_dir>/backup-state.toml` (mode `0600`) stores
  non-secret last-run metadata, deferred `prune_pending` flags, and
  per-repository scheduled verification progress keyed by Restic repository
  ID.

Inside each repository, a backup run consists of:

- One `kind:app` snapshot per completed app (storing `/apps/<app>`).
- One `kind:config` snapshot holding `manifest.toml`, `config/config.toml`,
  `config/env.toml` (when present), and every registered stack (including
  `compose.local.yml`, excluding `.compose.auto*.yml` and their former names).
  holo tags `kind:config` as `state:pending` during write and promotes it only
  after exit 0 so an interrupted write never appears as a published run.

Inside the backup helper container, holo immediately drops from root to your
host user ID and group ID while keeping only `CAP_DAC_READ_SEARCH`, so it can
read root-owned app files while writing all local repository and cache files
owned by your host user.

`holo backup ls` reads snapshot summary tags with `--no-lock` (never blocking
on or creating locks) and lists runs newest first in aligned columns:

```text
20261202T030000Z (5h ago)  complete  3 apps  1.7 GiB  snapshot
20261201T030000Z (1d ago)  complete  3 apps  1.6 GiB  snapshot
total  2 runs  3.3 GiB
```

- When `backup_keep_local` is `0`, `holo backup ls` queries the remote
  repository automatically.
- If a run name contains an invalid date or time, `holo backup ls` and
  `holo backup show` display the name without an age.
- `latest` selects the newest published run (which may contain failed apps).
- An `incomplete` run has app snapshots without a promoted `kind:config`
  snapshot.

`holo backup show [run] [--remote] [--host <host>] [--json]` dumps
`manifest.toml` from the run's `kind:config` snapshot using `--no-lock` and
prints its metadata, apps (added packed bytes, total bytes, file count, mode,
snapshot ID), exclusion rules, skipped stack files, and errors. Stored secret
values from both the active `env.toml` and the snapshot's `env.toml` are
masked. It defaults to `latest` and refuses incomplete runs.

`holo backup verify [--remote] [--host <host>] [--read-data | --read-data-subset <spec>]`
takes the backup lock and runs `restic check --retry-lock 30s` on the active
repository:

```sh
holo backup verify
holo backup verify --remote --read-data-subset 5%
holo backup verify --host old-host
holo backup verify --read-data
```

- Passing `--host` implies `--remote`.
- `--retry-lock 30s` waits up to 30 seconds for a transient repository lock to
  clear before reporting a lock error.
- Without `--read-data` or `--read-data-subset`, Restic verifies repository
  structure, indexes, and trees, and checks pack presence and sizes without
  reading stored pack data.
- `--read-data-subset 5%` (or `1/10`) samples pack files; `--read-data` reads
  and verifies every pack file.
- Manual `holo backup verify` does not change scheduled verification progress
  in `backup-state.toml`.

`holo backup prune [--remote] [--max-unused <spec>] [--dry-run]` takes the
backup lock and runs `restic prune` to reclaim unreferenced pack data (default
`--max-unused 5%`):

```sh
holo backup prune --dry-run
holo backup prune --remote --max-unused 0
```

holo also runs `restic prune --max-unused 5%` automatically during maintenance
when retention forgets runs, when an app fails or a mutable-source rewrite
occurs, or on the next locked backup or upload after an interrupted run. If a
healthy run finishes with no expired runs and no deferred prune pending, holo
skips pruning.

`holo backup rm <run> [--remote]` takes the backup lock, refuses `latest`,
unpublishes `<run>` by forgetting its `kind:config` snapshot first, forgets
the remaining `kind:app` snapshots for that run and host, and runs
`restic prune --max-unused 5%`. Without `--remote` under
`backup_keep_local >= 1`, it leaves the remote repository untouched.

## Keep the newest runs

holo applies retention at the whole-run level, never deleting a single app
snapshot out of a retained run. A healthy run has every app marked complete.

### Local retention

`backup_keep_local` (default `1`, range `0` to `1000`) uses keep-last only:
holo keeps the newest `backup_keep_local` healthy local runs and protects any
finished local run that still belongs in the remote retention window until it
is confirmed on the remote.

Before writing a local backup (`backup_keep_local >= 1`), holo checks free
space in `backup_dir` against the newest healthy run's packed added size (or
`backup-state.toml` when no local run exists). Set `backup_min_free` to leave
a minimum free margin:

```sh
holo config set backup_min_free 100G
```

If free space minus the estimate would fall below `backup_min_free`, holo
skips the backup and exits with 1 before stopping containers. Use `0` or unset
`backup_min_free` to turn off the minimum.

### Direct-to-remote mode (`backup_keep_local = 0`)

If you want backups to use zero local storage in `backup_dir`, set
`backup_keep_local` to `0`:

```sh
holo config set backup_remote holo_backup:
holo config set backup_keep_local 0
```

- `holo backup create` (including `--dry-run`) requires `backup_remote` when
  `backup_keep_local` is `0`.
- holo streams app data directly from the `--network none` helper container
  over a private Unix socket to
  `rclone serve restic --stdio --b2-hard-delete` on the host, writing directly
  to `<backup_remote>/<host>/repo`. `rclone` ignores `--b2-hard-delete` on
  non-B2 remotes such as Cloudflare R2, S3, and Google Drive.
- holo never creates `<backup_dir>/repo` and skips `backup_min_free`.
- In stop-per-app mode, containers remain stopped while their app streams to
  the remote. Use btrfs snapshot mode to keep containers running during
  uploads.

### Remote retention (keep-last and GFS)

On the remote repository, holo keeps the union of all configured healthy-run
windows:

- `backup_keep_remote` (default `14`, range `0` to `1000`): newest healthy
  runs.
- `backup_keep_daily` (unset by default, range `0` to `1000`): newest healthy
  run per calendar day.
- `backup_keep_weekly` (unset by default, range `0` to `1000`): newest healthy
  run per ISO week (Monday through Sunday).
- `backup_keep_monthly` (unset by default, range `0` to `1000`): newest
  healthy run per calendar month.

Example GFS schedule keeping 7 daily, 4 weekly, and 6 monthly remote runs:

```sh
holo config set backup_keep_remote 0
holo config set backup_keep_daily 7
holo config set backup_keep_weekly 4
holo config set backup_keep_monthly 6
```

- Day, week, and month buckets use the `timezone` preference (or UTC when
  `timezone` is unset). If a configured `timezone` cannot be loaded, holo
  fails before expiring any run.
- At least one of the four remote retention keys must be `1` or greater; if
  all four evaluate to `0`, `holo config set` warns and backup/upload refuses
  to run so retention can never delete every run.
- Failed and incomplete runs for this host are capped at the newest `2` per
  repository and never displace healthy recovery points.
- Snapshots belonging to other hosts in the same repository are never expired
  by this host.

## Copy runs to another place

A remote is any storage backend that `rclone` supports, such as Cloudflare R2,
Google Drive, S3, Backblaze B2, SFTP, SMB, or a mounted local folder (via an
rclone `alias` remote). See [rclone storage systems](https://rclone.org/overview/).

Because Restic encrypts all repository data client-side with
`RESTIC_PASSWORD`, you do not need an `rclone crypt` remote.

### Google Drive

Install `rclone` and run `rclone config` as the user who runs holo. Follow the
[Google Drive configuration](https://rclone.org/drive/#configuration) and name
the remote `holo_backup`.

```sh
holo config set backup_remote holo_backup:
holo backup create
```

Google Drive limits uploads to about 750 GB per day. holo sets
`RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=true` so uploads stop immediately on that
limit instead of retrying for hours. Set
`RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=false` in the environment to override it.

holo also sets `RCLONE_DRIVE_CHUNK_SIZE=128M` when no Drive remote in
`rclone config file` configures `chunk_size` and `RCLONE_DRIVE_CHUNK_SIZE` is
unset. On a host with little memory, add a smaller power of two (such as
`chunk_size = 32M`) under your Drive remote in `rclone config file`.

### Cloudflare R2 (or S3-compatible object storage)

Cloudflare R2 is S3-compatible with zero egress fees and supports fast
concurrent reads and writes for Restic repositories. Run `rclone config` or
configure an R2 remote in `rclone config file` (see
[rclone Cloudflare R2](https://rclone.org/s3/#cloudflare-r2)):

```ini
[r2]
type = s3
provider = Cloudflare
access_key_id = YOUR_ACCESS_KEY_ID
secret_access_key = YOUR_SECRET_ACCESS_KEY
endpoint = https://00000000000000000000000000000000.r2.cloudflarestorage.com
acl = private
no_check_bucket = true
```

Keep `no_check_bucket = true` if you use a bucket-scoped R2 API token, because
rclone otherwise checks or creates the bucket before uploading, and scoped
tokens reject `CreateBucket` with `403 AccessDenied`.

Then point holo at the bucket (and optional prefix):

```sh
holo config set backup_remote r2:example-backups
holo backup create
```

### How holo syncs and lists remote runs

When holo runs `rclone`, it clears `RCLONE_*` variables that filter, skip,
dump HTTP traffic, change verbosity, or redirect files or logs
(`RCLONE_EXCLUDE`, `RCLONE_MAX_SIZE`, `RCLONE_DUMP*`, `RCLONE_VERBOSE`,
`RCLONE_LOG_LEVEL`, `RCLONE_LOG_FILE*`, `RCLONE_SYSLOG`,
`RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`,
`RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, `RCLONE_NO_CHECK_DEST`), while
preserving backend settings such as `RCLONE_CONFIG`.

- With `backup_keep_local >= 1`, holo writes to `<backup_dir>/repo` first,
  initializes `<backup_remote>/<host>/repo` copying chunker parameters so
  deduplication works across copies, and copies missing finished runs with
  `restic copy` (confirming upload via canonical snapshot IDs).
- To retry copying local runs or run remote maintenance without creating a new
  backup, run `holo backup upload`. When `backup_keep_local` is `0`,
  `holo backup upload` applies remote retention and any deferred prune.
- If several hosts share one `backup_remote`, set a distinct `hostname`
  preference on each host. Each host gets `<backup_remote>/<host>/repo`.

```sh
holo backup upload
holo backup ls --remote
holo backup ls --remote --host old-host
holo backup ls --all
```

`holo backup ls --all` joins local and remote runs for this host:

```text
20261202T030000Z (5h ago)  local         complete  3 apps  1.7 GiB  snapshot
20261201T030000Z (1d ago)  local+remote  complete  3 apps  1.6 GiB  snapshot
20261130T030000Z (2d ago)  remote        complete  3 apps  1.6 GiB  snapshot
total  3 runs  4.9 GiB
```

If the remote copy of a local run has no promoted `kind:config` snapshot yet,
the place shows `local+remote(incomplete)`.

## Restore from a remote or another host

Remote runs restore directly from `<backup_remote>/<host>/repo` with no
separate download step.

```sh
holo backup ls --remote --host old-host
holo restore 20261201T030000Z --remote --host old-host --dry-run
holo restore 20261201T030000Z --remote --host old-host
```

To restore one app directly from the remote repository:

```sh
holo restore latest media/plex --remote --dry-run
holo restore latest media/plex --remote
```

To restore from an explicit local repository directory (such as a mounted USB
drive), pass `--repo` (and optional `--host` when the repository contains
multiple hosts):

```sh
holo restore latest --repo /mnt/usb/repo --dry-run
holo restore latest --repo /mnt/usb/repo --host old-host
```

## Back up on a schedule

Use a systemd user session to run backups daily or weekly. A systemd user
timer starts a command at a set time:

```sh
holo backup schedule daily
holo backup schedule weekly --day sat --at 02:30
holo backup schedule show
holo backup schedule off
```

The default time is `03:00`. For a weekly schedule, the default day is `sun`.
If `timezone` is set, the timer uses that time zone; otherwise it uses the
host's local time. Setting a schedule again replaces the previous schedule.

The timer runs a backup of all apps using the usual upload, retention, prune,
and periodic verification rules. If another command holds the backup lock, the
run fails and tries again at the next scheduled time.

holo tries to enable lingering so the timer runs after you log out. Use
`holo backup schedule show` to see the next run time, the result of the last
run, and the notification preference. Read logs with
`journalctl --user -u holo-backup`.

If you move the holo binary, set the schedule again from the new location.
The service inherits only `PATH` and `HOLO_CONFIG` from the shell where you
set the schedule; keep `RESTIC_PASSWORD` in `holo env` (not only in your
shell) and keep `rclone` settings in `rclone`'s own config file.

### Automatic scheduled verification

After a scheduled backup finishes backup creation, upload, retention, and
pruning cleanly, holo runs `restic check --retry-lock 30s` under the same
backup lock on each due active repository (`local` when
`backup_keep_local >= 1`, `remote` when `backup_remote` is set). Manual
`holo backup create` runs and failed scheduled runs skip automatic
verification.

Configure the interval and data scope with two host preferences:

```sh
holo config set backup_verify_days 7
holo config set backup_verify_data rotate/20
```

- `backup_verify_days` (default `7`, range `0` to `365`): minimum calendar
  days between automatic checks, evaluated in `timezone` (or UTC when unset).
  Set `0` to turn automatic scheduled verification off.
- `backup_verify_data` (default `rotate/20`): how much pack data each
  scheduled check reads:
  - `rotate/<t>` (`2` to `256`): deterministic pack-ID buckets via
    `--read-data-subset <n>/<t>`, advancing `1/<t>` through `<t>/<t>` across
    passing checks. Each check reads roughly `1/<t>` of packs (a small
    repository can have 0 or more packs in a slice), covering every pack that
    remains present across a full `<t>`-check cycle.
  - `off`: structural verification only. Restic still reads repository
    metadata, indexes, snapshots, and tree blobs, and runs no `--read-data*`
    pack checks.
  - `all`: reads and verifies every pack (`--read-data`).
  - `<p>%` (above `0` up to `100`): reads a random percentage of packs
    (`--read-data-subset <p>%`).
  - `<n><K|M|G|T>`: approximate data target (`--read-data-subset <n><unit>`).
    Restic converts the target into a percentage of whole packs and reads at
    least one pack when packs exist, so actual reads can exceed `<n><unit>`.

holo stores each repository's verification date and next slice in
`backup-state.toml`, keyed by Restic's repository ID. Replacing a repository
makes verification immediately due at slice `1`; changing the `rotate/<t>`
denominator resets rotation to slice `1` at the next due check. On
a failed check, holo warns, keeps the failing slice due for the next run,
still verifies the remote repository if local failed, and exits with 1. On
`SIGINT` or `SIGTERM`, holo stops verification, keeps the saved backup run
and any earlier completed repository pass, leaves the interrupted repository
due, and exits with 130.

If a schedule was installed by an older holo whose service runs
`holo backup create` without `--scheduled`, automatic verification does not
run until you set the schedule again (`holo backup schedule show` warns on
stderr).

### Get backup notifications

Pushover sends messages to your devices. Store your Pushover application token
and user key with `holo env`, turn on notifications, and install or refresh
the schedule:

```sh
holo env set PUSHOVER_APP_TOKEN
holo env set PUSHOVER_USER_KEY
holo config set backup_notify pushover
holo backup schedule daily
```

When holo installs the timer, it sends a test message and reports
`sent a Pushover test notification`. Manual backups send no messages.

The start message names the host, the run time, and the apps. The finish
message gives one fact per line with packed added bytes and total logical
bytes per app:

```text
Run 2026-12-03 06:00 UTC, took 21s
Apps 2, added 4.2 MiB, 77.0 MiB total
• app1 (added 4.2 MiB, 77.0 MiB total)
• app2 (added 0 B, 3.0 KiB total)
Remote uploaded
Cleanup removed 1 local run
Verify local and remote passed (slice 1/20)
Free in backup_dir 59.2 GiB
```

- The apps are ordered largest total size first. If a message would exceed
  Pushover's 1,024-character limit, holo keeps every labelled line (including
  `Verify` when verification ran) and ends
  the list with `• … <N> more apps`.
- A `Failed` line lists any app failures; `(restart)` means holo could not
  start that app's containers again.
- When scheduled verification runs, the `Verify` line reports the mode
  (`slice <n>/<t>`, `structure only`, `all data`, `<p>% data`, or
  `<n><K|M|G|T> data`) and outcome: `passed (<mode>)` or `failed (<mode>)`
  when one repository is active, `local and remote passed (<mode>)` when both
  local and remote pass with the same mode, or semicolon-separated
  per-repository results otherwise. When no repository is due, holo omits the
  `Verify` line.
- A verification failure sends `Backup failed on <host>` at priority 1. An
  interruption during verification sends `Backup interrupted on <host>` at
  priority 1 stating that the run was saved and verification was interrupted.
- When `backup_keep_local` is `0`, the `Remote` line shows `direct` and holo
  omits `Free in backup_dir`.
- When `backup_min_free` skips a scheduled run, Pushover reports `skipped`
  with the free space and minimum, and `holo backup schedule show` reports
  `failed`.

To turn off notifications, run `holo config unset backup_notify`.

## Backup modes

holo backs up each app in one of three modes:

- Snapshot: holo makes one read-only btrfs snapshot of `data_dir`, and reads
  the apps from it. The containers keep running.
- Stop per app: holo stops the containers of one app, backs up its folder, and
  starts them again.
- Live: holo reads the folders while the containers run.

### Snapshot mode

A snapshot records a filesystem at one moment. A btrfs snapshot captures the
disk state as if power cut out at that moment, so databases recover cleanly
from their journals.

On a new server, [Set up a host](host-setup.md#make-opt-a-btrfs-filesystem)
sets up `/opt` as a btrfs filesystem with the right mount options. To use
snapshots on an existing host:

1. Install `btrfs-progs` on the host.
2. Make `data_dir` a btrfs subvolume owned by your user:

   ```sh
   sudo btrfs subvolume create /srv/storage/apps
   sudo chown "$(id -u):$(id -g)" /srv/storage/apps
   ```

3. Stop any running apps and move their data into the subvolume.
4. Set `data_dir`:

   ```sh
   holo config set data_dir /srv/storage/apps
   ```

5. Add `user_subvol_rm_allowed` to the `/etc/fstab` entry for that btrfs
   filesystem:

   ```fstab
   LABEL=example-data /srv/storage btrfs defaults,user_subvol_rm_allowed 0 0
   ```

6. Reboot and run `holo backup create --dry-run` to confirm snapshot mode.

See [btrfs mount options](https://btrfs.readthedocs.io/en/latest/ch-mount-options.html).

For folders marked `nodatacow` (`+C`) via `holo.btrfs.nocow`, blocks written
while the temporary snapshot exists do a one-time copy-on-write; once holo
deletes the snapshot, unshared extents return to in-place `nodatacow` writes.
Apps on separate mounts or containing a mount use stop-per-app mode. Each
directory mount point inside an app stays as an empty folder, while a nested
file bind mount is excluded. During live or stopped backups, an excluded
entry, special file, or mount point whose path contains a literal newline
fails that app before Restic reads any data (use a btrfs snapshot or rename
the entry). To back up an app with a nested btrfs subvolume,
exclude that subvolume with a [backup rule](#backup-rules); an unexcluded
nested subvolume inside a snapshot fails that app.

Before backup and restore, holo removes stale snapshots in `data_dir` and
stops if cleanup fails. A dry run reports stale snapshots and leaves them in
place.

### Stop-per-app mode

holo stops containers with a writable bind mount into the app folder.
Containers sharing another container's network namespace stop first and start
after their provider. If a container that must stop runs with `--rm` or is
paused, holo fails that app before stopping any container.

If a container has a writable bind of all of `data_dir` or a parent folder,
holo warns once and keeps it running for apps where it has no writable bind
inside the app folder.

### Live mode

Use `--live` to read app folders while containers run. A live backup can
contain files from different moments.

## Backup rules

Put `backup.toml` next to the `compose.yml` of an app to set its rules:

```toml
skip = false
exclude = ["/cache/", "*.tmp", "logs/**/debug.log"]
```

You can also set labels on a Compose service that binds an app folder with a
supported name:

```yaml
labels:
  holo.backup.skip: "false"
  holo.backup.exclude: |
    /cache/
    *.tmp
  holo.backup.stop: "false"
```

Write `$$` for a literal `$` in a Compose label. holo reads the label as the
container gets it, so `/$$RECYCLE.BIN/` excludes `/$RECYCLE.BIN/`.

holo reads labels from every Compose profile and retries with only the active
profiles if Compose cannot read them all.

- If a service binds more than one app folder, `holo.backup.skip` and
  `holo.backup.exclude` apply to the app of the same stack with the service's
  name (otherwise holo warns and ignores both labels; use `backup.toml`).
- An app address on the command line overrides `skip = true`.
- `holo.backup.stop: "false"` keeps a container running during backup. A
  restore always stops containers that bind the app data.
- Disabled services use their `backup.toml`, not Compose labels.

Use `--exclude` more than once to add patterns for one run. Patterns use
`.gitignore` syntax relative to the app folder:

- A name without a slash matches at any depth.
- A leading slash anchors at the app folder.
- A trailing slash matches only directories.
- `**` matches across directories.
- `!` keeps a path that an earlier pattern excludes (cannot re-include files
  inside an excluded directory, which stays empty).
- Escape a trailing literal space with a backslash (`\ `).

holo evaluates `.gitignore` rules itself before running Restic so excluded
directories (even from slashless rules) stay empty, device nodes and FIFOs are
skipped with a warning (allowing restores without `CAP_MKNOD`), and sockets
are skipped silently. In `live` and `stopped` modes, if a running writer
creates an excluded entry after the pre-walk, holo rewrites the snapshot to
remove it. If Restic reports exit code 3, holo treats vanished files strictly
below the app root as warnings and fails the app (forgetting the partial
snapshot) on any other read error so a broken backup never displaces your last
healthy recovery point.

holo masks stored `holo env` values in previews, logs, and `holo backup show`
output, and never passes exclusion patterns or passwords on `docker` or
`restic` command lines.

## Restore on a new host

1. Install Docker, holo, static `restic` 0.18.0 or newer, and (for remote
   restores) `rclone` with the backup remote configured.
2. Provide `RESTIC_PASSWORD` in `holo env` or the environment:

   ```sh
   holo env set RESTIC_PASSWORD
   ```

3. Preview and restore from the remote or from a mounted repository folder.
   Because `holo config set` and `holo env set` create a local `config.toml`
   and `env.toml` that differ from the archived host files, pass
   `--overwrite-config` so restore moves those temporary files aside under a
   `.replaced-<time>` name and replaces them with the archived configuration
   and secrets:

   ```sh
   holo config set backup_remote r2:example-backups
   holo restore latest --remote --host old-host --dry-run --overwrite-config
   holo restore latest --remote --host old-host --overwrite-config
   holo config
   ```

   For an explicit local repository path instead of a remote (add
   `--overwrite-config` when the `env.toml` created in step 2 differs from the
   archived `env.toml`):

   ```sh
   holo restore latest --repo /mnt/usb/repo --dry-run
   holo restore latest --repo /mnt/usb/repo
   ```

4. Review the restored host preferences. When they match the new host, run
   `holo docker up` to deploy the stacks. holo does not start stacks
   automatically after restoring configuration.

With no app addresses, restore writes configuration and stacks first, then
restores app data.

- Use `--config` for configuration and stacks alone, or `--apps` for app data
  alone. Naming an app address restores only app data.
- When the original stack was under the default `stacks_dir`, holo maps it to
  the new home folder.
- A full restore uses `data_dir` from the restored configuration. Set
  `HOLO_DATA_DIR` to override it on the new host.
- Set target `uid` and `gid` before restoring if containers use different IDs
  on the new host. Restore remaps recorded IDs to target IDs while keeping
  root and other owners unchanged, and preserves `security.capability`,
  setuid/setgid bits, POSIX ACLs, app-root permissions, and timestamps.
- Restore skips `security.*` extended attributes except `security.capability`
  so the target host applies its own SELinux labels.
- When restoring an app onto btrfs with `holo.btrfs.nocow` directories, holo
  verifies those paths against the snapshot, pre-creates and marks them `+C`
  before extraction, and passes `--exclude-xattr btrfs.*` for that app so
  restored database files inherit `nodatacow` without `EINVAL` (non-nocow
  `btrfs.*` attributes on that app are not restored).
- When restoring an app onto btrfs beside an existing live folder on the same
  mount, holo seeds the staging folder with reflinks of non-empty regular files
  present in both the snapshot and the live folder, then runs
  `restic restore --overwrite always` without `--sparse`. Unchanged files share
  on-disk extents and skip remote downloads even when free space covers a full
  copy. Verified `holo.btrfs.nocow` directories and live `+C` files are never
  reflinked, so running databases do not take copy-on-write splits. Unchanged
  sparse files keep their holes through reflinks; newly written or modified
  files are written dense (and on a `compress=` btrfs mount, Restic's
  preallocation for multi-blob files may also leave newly written files
  uncompressed).

## Replace files that exist

If a configuration file or stack folder differs, restore stops during its
checks. Pass `--overwrite-config` to move existing copies aside under a
`.replaced-<time>` name and install the backup copy.

An app restore keeps the previous app folder as `.<name>.replaced-<time>` and
notes `old data is in <path>`. Pass `--discard-old` to remove it after the
containers restart. On btrfs, unchanged files in `<name>` and
`.<name>.replaced-<time>` share extents, so deleting `.<name>.replaced-<time>`
reclaims only the extents that changed rather than the folder's full apparent
size.

A restore stops the app's containers and restarts them afterward. If no
container of an enabled app in an enabled stack was running, holo starts
nothing and tells you which stack to start with `holo docker up <stack>`.
Disabled services and services in disabled stacks receive no `holo docker up`
hint.

Each restore lists leftover folders in `data_dir`:

- `.<name>.replaced-<time>`: previous data from an earlier restore.
- `.<name>.nocow-old-<time>`: previous copy-on-write data from
  `holo system btrfs nocow --keep-old` or a failed migration.
- `.<name>.restore-*`: left by an interrupted restore. Check it before
  removing it; if a restore stopped during exchange, it may hold your old live
  data.

## If something goes wrong

- If holo reports that `RESTIC_PASSWORD` is not set, run
  `holo env set RESTIC_PASSWORD` and save an offline copy.
- If holo reports `RESTIC_PASSWORD does not unlock the repository`, check the
  stored password with `holo env get RESTIC_PASSWORD`.
- If holo reports that `restic` is missing, older than `0.18.0`, or
  dynamically linked, install a static `restic` 0.18.0 or newer release binary
  (for example `mise use -g restic`).
- If holo reports an active repository lock before stopping containers,
  another machine or process holds a non-stale lock on the repository. Wait
  for it to finish; stale locks from crashed processes expire after 30 minutes
  and are cleared automatically by `restic unlock` on the next backup or
  upload.
- If holo reports that `<backup_dir>/repo` is non-empty and not a Restic
  repository, move those files aside or choose a different `backup_dir`.
- If you switched `backup_keep_local` from `1` or more to `0` and holo warns
  about an existing `<backup_dir>/repo`, verify your runs are on the remote
  with `holo backup ls --remote` and remove `<backup_dir>/repo` when you no
  longer need it.
- If holo reports that all remote retention counts are `0`, set at least one
  of `backup_keep_remote`, `backup_keep_daily`, `backup_keep_weekly`, or
  `backup_keep_monthly` to `1` or greater.
- If holo reports that `timezone` cannot be loaded, fix the IANA zone name
  with `holo config set timezone <zone>` (or unset it for UTC).
- If holo reports `backup_dir has <free> free` or `skipped the backup`, free
  space, lower `backup_min_free`, or switch to direct-to-remote mode
  (`backup_keep_local = 0`).
- If `holo restore` reports `not enough free space in data_dir`:
  - On btrfs, an apps-only restore of one app beside an existing live folder
    (for example, `holo restore <run> <app>`) defers space rejection until
    after reflink seeding. With `--dry-run`, holo prints the plan, warns that
    space is unconfirmed until live reuse is checked, and starts no helper
    container. During the real restore, holo checks that Restic's estimated
    logical restore size plus a safety reserve (`min(1 GiB, capacity / 100)`)
    fits in free space after seeding; if not, it deletes the staging folder
    before stopping any container. Full and multi-app restores still check
    aggregate free space upfront.
  - When live app folders exist and each app fits individually, restore one app
    at a time with `--discard-old`. If you are splitting a full restore on a
    host without registered stacks or where the backup uses a different
    `data_dir`, run `holo restore <run> --config` first (adding
    `--overwrite-config` if `config.toml` already differs); an `--apps` restore
    keeps the current `data_dir` and does not need `--config`. When no live
    folders exist, `--discard-old` frees nothing — free space in `data_dir`
    first.
  - When an oversized live app blocks a multi-app or full restore on btrfs,
    restore that app individually (`holo restore <run> <app>`) to reuse
    unchanged live data (running `holo restore <run> --config` first when
    needed), and restore other apps separately.
  - When a single app still exceeds free space (on non-btrfs, without a live
    folder, or after reusing unchanged live data on btrfs), first verify the
    exact repository you plan to restore from (`holo backup verify
    --read-data`, passing `--remote` and `--host <host>` when restoring from a
    remote or another host, or `restic -r <repo> check --read-data` for
    `--repo`). Stop the app's containers, move the live folder to another
    filesystem (keeping it until the restore succeeds), and run `holo restore`
    again. Only remove the live folder if no other filesystem is available and
    full `--read-data` verification passed.
- If holo reports that an app data folder overlaps a stack or contains the
  active configuration, keep `config.toml`, `env.toml`, `backup-state.toml`,
  `locks/`, and `backup-stopped` outside app folders and stacks.
- If holo reports `no app has a data folder in data_dir` or that `config.toml`
  is missing while an earlier healthy run recorded apps or stacks, mount the
  missing filesystem or restore configuration with
  `holo restore <run> --config` (adding `--remote` if needed).
- If a run has failed apps, a full restore or `--apps` warns, skips the failed
  apps, restores the rest, and exits with 1. Naming a failed app stops during
  checks.
- If holo stops on Ctrl-C or `SIGTERM`, it signals `restic` first so the
  repository lock releases cleanly before stopping the `rclone` bridge,
  restarts any containers it stopped, records a deferred prune for the next
  locked backup or upload, and exits with 130. A second signal force-stops
  active helpers and `rclone`, preserves `backup-stopped`, and exits at once
  with 130. On the next backup or restore, holo recovers containers listed in
  `backup-stopped` before touching any repository.
- If a backup or restore fails because another command holds `backup.lock`,
  wait until that command finishes and try again.
- If `holo backup verify` or automatic scheduled verification reports
  repository damage, check disk health or remote storage before expiring older
  runs, and inspect `journalctl --user -u holo-backup`. On an egress-metered
  remote, lower verification reads with `holo config set backup_verify_data off`
  (or a target such as `500M`), or disable scheduled checks with
  `holo config set backup_verify_days 0`.
- If `holo backup schedule show` shows `failed`, read the log with
  `journalctl --user -u holo-backup`.
