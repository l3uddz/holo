## ADDED Requirements

### Requirement: Back up the host

`holo backup create [<address>…]` SHALL write one run: a folder in `backup_dir` that holds `holo.tar.zst`, one `apps/<name>.tar.zst` for each app it covers, and `manifest.toml`. Without an address, the run SHALL cover every service of every registered stack. With addresses (`name` or `stack/name`), it SHALL cover only those services. Every run SHALL include `holo.tar.zst`. holo SHALL exit with 0 when every archive was written.

#### Scenario: Full run

- **GIVEN** the registered stacks `infra`, with `dockflare`, and `media`, with `plex`, and the folders `/opt/dockflare` and `/opt/plex`
- **WHEN** the user runs `holo backup create`
- **THEN** holo writes `holo.tar.zst`, `apps/dockflare.tar.zst`, `apps/plex.tar.zst` and `manifest.toml` in a new run folder, and exits with 0

#### Scenario: One app

- **WHEN** the user runs `holo backup create plex`
- **THEN** the run holds `holo.tar.zst` and `apps/plex.tar.zst`, and no other app archive

#### Scenario: Unknown address

- **WHEN** the user runs `holo backup create nope`
- **THEN** holo fails before it changes anything and names the address

### Requirement: Run folder

holo SHALL name a run after its start time in UTC, as `YYYYMMDDTHHMMSSZ`, and write it as `<name>.partial` until the run ends. It SHALL then rename it to its name. Run folders SHALL have mode 0700 and their files mode 0600. holo SHALL never delete a run. `holo backup ls`, `verify` and `restore` SHALL treat a `.partial` folder as incomplete.

#### Scenario: Interrupted run

- **WHEN** holo is killed while it writes a run
- **THEN** the run folder keeps its `.partial` name, and `holo backup ls` lists it as incomplete

### Requirement: Manifest

`manifest.toml` SHALL hold the format version 1, the holo version, the run time, the host, `data_dir`, `stacks_dir`, each stack's path, and per archive its kind, name, stack, mode (`snapshot`, `stopped` or `live`), SHA-256, size, bytes read, files, patterns with sources, skipped stack files, status and error. holo SHALL refuse a manifest with a newer format version or an app name that is not a DNS label, or a stack name that the registry does not allow.

#### Scenario: Newer format

- **GIVEN** a run whose manifest has format version 2
- **WHEN** the user runs `holo backup verify` or `holo restore` on it
- **THEN** holo fails and says that a newer holo wrote the run

### Requirement: Backup folder checks

Before a run, holo SHALL create `backup_dir` with mode 0700 when it is missing. It SHALL refuse a `backup_dir` that is inside `data_dir`, inside a registered stack, or inside the folder of the config file, compared as real paths, and change nothing.

#### Scenario: Backup folder in the data folder

- **GIVEN** `data_dir` is `/opt` and `backup_dir` is `/opt/backups`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails, names both preferences, and writes nothing

### Requirement: App data

An app SHALL be one service, and its data the folder `<data_dir>/<name>`. Each archive member's path SHALL be relative to that folder. holo SHALL back up disabled services too. A service without that folder SHALL get a note and no archive. Once per run, holo SHALL warn about each Docker named volume and each bind source under `data_dir` that lies in no app's folder, and note the visible folders in `data_dir` that belong to no service.

#### Scenario: Service without data

- **GIVEN** the service `autoheal` and no folder `/opt/autoheal`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `autoheal` has no data folder, and writes no archive for it

#### Scenario: Named volume

- **GIVEN** a service whose Compose file mounts the named volume `cache`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns that the volume `cache` is not backed up, and finishes the run

### Requirement: Config archive

`holo.tar.zst` SHALL hold the config file, `env.toml` when it exists, and the files of every registered stack, including `.env`, `.holo-stack`, `.disabled` and `compose.local.yml`, but not the `compose.auto*.yml` files that holo generates. holo SHALL write it first, as the user. holo SHALL skip a stack file that the user can't read with a warning that names it, and list it in the manifest.

#### Scenario: Unreadable stack file

- **GIVEN** a file in a stack folder that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file, leaves it out of `holo.tar.zst`, lists it in the manifest, and finishes the run

### Requirement: Snapshot

When `data_dir` is the root of a btrfs subvolume that the user owns, `btrfs` is on `PATH`, and the filesystem is mounted with `user_subvol_rm_allowed`, holo SHALL run `btrfs subvolume snapshot -r <data_dir> <data_dir>/.holo-snapshot-<time>` as the user and read every app from it. When a condition fails or the snapshot command fails, holo SHALL note why and stop per app instead.

#### Scenario: Snapshot run

- **GIVEN** a usable btrfs `data_dir`
- **WHEN** the user runs `holo backup create`
- **THEN** holo makes one read-only snapshot, reads every app from it, stops no container, and records the mode `snapshot`

#### Scenario: Mount option missing

- **GIVEN** `data_dir` is a btrfs subvolume, but the filesystem is mounted without `user_subvol_rm_allowed`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that the mount option is missing and stops per app

### Requirement: Snapshot removal

After the apps, holo SHALL run `btrfs property set -ts <snapshot> ro false` and `btrfs subvolume delete <snapshot>`, also when an app failed or the run was interrupted. Each run SHALL first delete `.holo-snapshot-*` subvolumes in `data_dir` that an earlier run left, with a note. When a delete fails, holo SHALL exit with 1 and print both commands.

#### Scenario: Snapshot left by a killed run

- **GIVEN** `/opt/.holo-snapshot-20261130T010000Z` from a run that was killed
- **WHEN** the user runs `holo backup create`
- **THEN** holo deletes it with a note before it makes its own snapshot

### Requirement: App on its own subvolume

When an app's folder is a mount point or a subvolume root of its own, holo SHALL note that the snapshot can't hold it and stop per app for that app. When the snapshot holds an empty subvolume folder deeper inside an app, that app SHALL fail, naming the path.

#### Scenario: App folder is a subvolume

- **GIVEN** a usable snapshot and `/opt/plex` is a subvolume of its own
- **WHEN** the user runs `holo backup create`
- **THEN** holo reads the other apps from the snapshot and backs up `plex` with a stop

### Requirement: Stop per app

Without a snapshot, holo SHALL back up one app at a time: stop every running container with a writable bind of the app's folder or a path in it, except one labelled `holo.backup.stop: "false"`, and the containers that use its network namespace; archive the app; then start the same containers with `docker start`, providers first. A container that binds all of `data_dir` or a parent SHALL get a warning and not stop.

#### Scenario: Stop and start

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo runs `docker stop` for `plex`, writes `apps/plex.tar.zst`, runs `docker start` for `plex`, and records the mode `stopped`

#### Scenario: Shared network namespace

- **GIVEN** the container `vpn` binds `/opt/vpn` and the container `client` uses `network_mode: service:vpn`
- **WHEN** holo backs up `vpn` without a snapshot
- **THEN** holo stops `client`, then `vpn`, and after the archive starts `vpn`, then `client`

#### Scenario: Container that never stops

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has the label `holo.backup.stop: "false"`
- **WHEN** holo backs up `plex` without a snapshot
- **THEN** holo doesn't stop `tunnel`

### Requirement: Live backup

With `--live`, holo SHALL make no snapshot, stop no container, read the live folders, and record the mode `live`.

#### Scenario: Live run

- **WHEN** the user runs `holo backup create --live`
- **THEN** holo runs no `btrfs` command and no `docker stop`

### Requirement: Containers come back

holo SHALL start every container it stopped, also after a failed archive and after SIGINT, SIGTERM or SIGHUP, and then exit with 130 on a signal. Before it stops containers, holo SHALL list their IDs in `backup-stopped` next to the config file. Each backup and restore SHALL first start the containers listed in a `backup-stopped` left behind, with a note, and remove the file.

#### Scenario: Ctrl-C during a stop

- **GIVEN** holo stopped `plex` to back it up
- **WHEN** the user presses Ctrl-C
- **THEN** holo stops its helper, starts `plex`, keeps the run as `.partial`, and exits with 130

#### Scenario: Killed during a stop

- **GIVEN** holo was killed after it stopped `plex`, so `backup-stopped` lists `plex`
- **WHEN** the user next runs `holo backup create` or `holo restore`
- **THEN** holo first starts `plex` with a note

### Requirement: Exclusions

holo SHALL leave out of an app's archive the paths that match the union of the `exclude` list in `<stack>/<name>/backup.toml`, the lines of the label `holo.backup.exclude`, and each `--exclude`. Patterns SHALL use `.gitignore` syntax relative to the app's folder. An excluded folder SHALL stay in the archive as an empty folder. holo SHALL reject an invalid pattern before any snapshot or stop, and record each pattern with its source in the manifest.

#### Scenario: Patterns from three places

- **GIVEN** `media/plex/backup.toml` with `exclude = ["Cache/"]`, the label `holo.backup.exclude: "*.log"` on the `plex` service, and `--exclude Transcode/`
- **WHEN** the user runs `holo backup create plex --exclude Transcode/`
- **THEN** `apps/plex.tar.zst` holds the `Cache/` and `Transcode/` folders empty, and no `.log` file

#### Scenario: Pattern without a slash

- **GIVEN** the pattern `*.tmp`
- **WHEN** holo backs up an app with `a.tmp` and `x/y/b.tmp`
- **THEN** the archive holds neither file

### Requirement: Skip an app

holo SHALL leave out an app whose `backup.toml` has `skip = true`, or whose service carries the label `holo.backup.skip: "true"`, with a note. An address named on the command line SHALL override the skip.

#### Scenario: Skipped app

- **GIVEN** `media/cache/backup.toml` with `skip = true`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `cache` is skipped, and writes no archive for it

#### Scenario: Named address

- **WHEN** the user runs `holo backup create cache`
- **THEN** holo backs up `cache` and notes that it overrides the skip

### Requirement: Backup settings file

`<stack>/<name>/backup.toml` SHALL be optional and hold only `skip`, a boolean, and `exclude`, a list of strings. holo SHALL fail on an unknown key or a wrong type, naming the file, before any snapshot or stop.

#### Scenario: Unknown key

- **GIVEN** `backup.toml` with `exclude_dirs = ["x"]`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails, names the file and the key, and changes nothing

### Requirement: Labels belong to the app their service binds

The labels `holo.backup.skip` and `holo.backup.exclude` on a Compose service SHALL count for the app whose folder that service binds. A service that carries one of them and binds no app's folder, or the folders of several apps, SHALL fail the run before any snapshot or stop, naming the service. holo SHALL note that labels of disabled services aren't read.

#### Scenario: Label on a service without data

- **GIVEN** the Compose service `proxy` has `holo.backup.skip: "true"` and binds no folder in `data_dir`
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails and names `proxy`

### Requirement: Reading the stacks

holo SHALL resolve each registered stack as `holo docker config` does, which rewrites the stack's generated Compose files, and log that only at debug level. When a stack doesn't resolve, holo SHALL warn with the stack and the error, back up its apps with only their `backup.toml` rules, and record in the manifest that its labels weren't read.

#### Scenario: Stack that doesn't resolve

- **GIVEN** the stack `media` fails `docker compose config`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names `media`, still backs up its apps, and exits with 0 when they were written

### Requirement: Helper container

holo SHALL archive and unpack app data in a container that runs holo's own binary as root: `docker run --rm -i --pull never --log-driver none --network none --read-only --user 0:0 --cap-drop ALL --security-opt no-new-privileges` with only the capabilities the step needs, from a local image that holo makes with `docker import` from an empty archive when it is missing.

#### Scenario: First run

- **GIVEN** no image `holo-helper:empty`
- **WHEN** the user runs `holo backup create`
- **THEN** holo runs `docker import` once to make it, and pulls no image

#### Scenario: Helper left by a killed run

- **GIVEN** a running container labelled `holo.helper=1`
- **WHEN** the user runs `holo backup create` or `holo restore`
- **THEN** holo kills it with a note before it starts

#### Scenario: Binary that can't run in the helper

- **GIVEN** a holo binary that needs shared libraries
- **WHEN** the helper container fails to start it
- **THEN** holo fails and says to use the static release binary

### Requirement: Archive contents

An app archive SHALL be a zstd-compressed tar archive, readable by GNU tar, whose first member is the app folder itself. It SHALL keep numeric owners, modes, exact times, extended attributes and ACLs of files, folders and links, hard links and sparse files. holo SHALL skip sockets, skip FIFOs and devices with a warning, not cross other mounts, and warn about a file that changed while read.

#### Scenario: Readable without holo

- **WHEN** the user runs `zstd -d < apps/plex.tar.zst | tar -x -C /tmp/plex`
- **THEN** the files of `/opt/plex` appear in `/tmp/plex`

#### Scenario: Root-owned file

- **GIVEN** `/opt/ss/config.toml` is owned by root with mode 0600
- **WHEN** holo backs up `ss`
- **THEN** the archive holds the file with owner 0 and mode 0600

### Requirement: Failed apps

When one app fails, holo SHALL delete its partial archive, go on with the others, record the app as failed with its error in the manifest, finish the run under its final name, and exit with 1, naming each failed app. When the disk of `backup_dir` is full, holo SHALL end the run at once, clean up, keep the folder `.partial`, and exit with 1.

#### Scenario: One app fails

- **GIVEN** the archive of `plex` fails
- **WHEN** the user runs `holo backup create`
- **THEN** the other apps are written, the manifest marks `plex` as failed, and holo exits with 1

### Requirement: One run at a time

`holo backup create` and `holo restore` SHALL take an exclusive lock on `backup.lock` next to the config file, and fail at once when another backup or restore holds it.

#### Scenario: Second run

- **GIVEN** a backup is running
- **WHEN** the user runs `holo backup create` again
- **THEN** holo fails and says that a backup or restore is running

### Requirement: Dry run

With `--dry-run`, `holo backup create` SHALL print whether it would use a snapshot, a stop or neither, and why; each app with its folder, its exclude patterns and their sources, and the containers it would stop; the skipped apps; the warnings; and the free space of `backup_dir`. It SHALL make no snapshot, stop no container, and write no run folder.

#### Scenario: Plan only

- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the plan, runs no `docker stop` and no `btrfs` command, and creates no run folder

### Requirement: List runs

`holo backup ls` SHALL print one line per run in `backup_dir` to stdout, newest first, with the run name, its state (`complete`, `failed: <n>` or `incomplete`), the number of apps, the total size and the modes.

#### Scenario: Runs listed

- **GIVEN** a complete run and an interrupted one
- **WHEN** the user runs `holo backup ls`
- **THEN** stdout lists both, and marks the interrupted one `incomplete`

### Requirement: Verify a run

`holo backup verify [<run>]` SHALL check, for the given run or `latest`, each archive's SHA-256 against the manifest and read every archive to its end. It SHALL exit with 0 when all pass, and fail naming each archive that doesn't.

#### Scenario: Damaged archive

- **GIVEN** `apps/plex.tar.zst` was changed after the run
- **WHEN** the user runs `holo backup verify`
- **THEN** holo fails and names `apps/plex.tar.zst`

### Requirement: Secrets stay out of output

holo SHALL never print the contents of an archived file, of `env.toml`, or of a container's environment. Its output SHALL name files, sizes and counts only.

#### Scenario: Stored token

- **GIVEN** `holo env` holds `CLOUDFLARE_API_TOKEN`
- **WHEN** the user runs `holo backup create` and `holo restore` at any verbosity
- **THEN** the token's value appears in no output
