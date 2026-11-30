# Design

## Context

See proposal.md for the motivation. The current state that shapes the approach:

- **Config.** The config file lives at `$HOLO_CONFIG`, else at `$XDG_CONFIG_HOME/holo/config.toml`, else at `~/.config/holo/config.toml`. `env.toml` sits next to it with mode 0600. Changes to both files run one at a time under `File::try_lock` in `holo-config/src/lock.rs`.
- **Stacks.** A stack is a registered folder, and its services live at `<stack>/<name>/compose.yml`. Service names are DNS labels and unique across registered stacks.
- **App data.** Every template and `holo docker new` put an app's data at `${HOLO_DATA_DIR}/<name>`. holo creates such folders as the user with mode 0750 (`mounts.rs`). Containers usually run as `HOLO_UID:HOLO_GID`, but third-party images may write files as root or other users.
- **Docker.** holo runs as a normal user in the `docker` group and drives `docker` as a subprocess. `exec.rs` is `pub(crate)` in `holo-docker`.
- **The resolved Compose configuration.** `Deployment::resolved` regenerates `compose.auto.yml`, the labels file and the ingress file, and logs `done!` lines and route notes. Then it returns the resolved JSON, which can hold secrets. Nothing in it links a Compose service to the holo service folder it came from.
- **Dependencies.** The workspace has `tar` 0.4.46, `rustix` 1.1 with `fs`, and `sha2`. It has no time crate. `unsafe_code` is forbidden.
- **The `tar` crate's limits**, checked in its source:
  - `unpack_in` skips the `.` member, so the destination keeps the unpacker's owner and mode;
  - it sets extended attributes only on regular files;
  - it sets times in whole seconds and ignores PAX `mtime`;
  - it silently skips `..` members.

  Its builder writes sparse files only as GNU headers, and `append_file` copies to EOF after it sized the header from `fstat`.
- **Kernel rules for btrfs,** checked in `fs/btrfs/ioctl.c`:
  - The owner of a subvolume root may snapshot it, also into a folder inside itself, and may clear its read-only flag.
  - Without `CAP_SYS_ADMIN`, a delete needs `user_subvol_rm_allowed` and write permission on the subvolume root. A read-only subvolume refuses that write, so a user clears the flag first.
  - `btrfs subvolume delete` as a user needs no search ioctl. Some versions print a warning about the default subvolume.
- **Task 1 results, on Docker 29.10.1 with overlay2 and AppArmor and seccomp on:**
  - **The image.** `docker import` of a 10 KiB empty tar gives a runnable image of size 0. A bind-mounted static musl binary runs in it with every D4 flag.
  - **Capabilities.** With only `DAC_READ_SEARCH`, root reads a file of another owner with mode 0600; without it, it can't. The extract capabilities set owner, mode, a user attribute and an ACL.
  - **Streams.** 2 GiB through `docker run` stdout took 1.1 s, and through stdin into a file 1.6 s, start included. A start costs about 0.15 s.
  - **Hashing.** The `sha2` crate hashes 2.3 GB/s. The stream and the hash aren't the bottleneck.
  - **`docker kill`** by name ends a `--rm` helper (exit 137) and leaves no container.
  - **A dynamically linked binary** makes `docker run` exit 255, with `exec <path>: no such file or directory` on stderr.
  - **`docker start` with a missing `-v` bind source** succeeds; Docker creates the folder as root.
- **The maintainer's test host,** checked before task 8 with btrfs-progs 6.14 on kernel 6.12:
  - `data_dir` is the top-level subvolume of its own btrfs filesystem, the user owns it, and `user_subvol_rm_allowed` is now set.
  - As the user, `btrfs subvolume snapshot -r <data_dir> <data_dir>/<name>` works, and the snapshot holds every app folder.
  - Nested subvolumes appear in it as empty folders with inode 2.
  - Deleting a read-only snapshot fails with `Read-only file system`. After `btrfs property set -ts <snapshot> ro false`, `btrfs subvolume delete` works.
  - Every delete as the user prints `WARNING: cannot read default subvolume id: Operation not permitted` on stderr, even when it works.

## Goals / Non-Goals

**Goals:**
- Consistent archives everywhere: from one snapshot on a prepared btrfs host, otherwise with a short stop per app.
- No root and no `unsafe` in holo. Root is used only in the helper container.
- As fast as the disk allows, on large files and on millions of small ones, with bounded memory.
- Every failure path brings stopped containers back, deletes the snapshot, and leaves no app without its folder.

**Non-Goals:** see the proposal. Also, no `--jobs` or `--level` option: the defaults below are fixed until a host shows a need.

## Decisions

### D1. Crates and modules

The commands `holo backup` and `holo restore` bring the heavy dependencies `zstd`, `ignore` and `signal-hook`. So they get a new crate, `holo-backup`:

| Module | Job |
|---|---|
| `lib.rs` | `BackupArgs`, `RestoreArgs`, `HelperArgs`, `run_backup`, `run_restore`, `run_helper` |
| `proc.rs` | its own small process runner: arguments, stdin and stdout pipes, its own process group, exit status |
| `apps.rs` | the apps and the coverage warnings |
| `rules.rs` | `backup.toml`, the labels and `--exclude`, merged per app |
| `snapshot.rs` | the snapshot checks, the `btrfs` commands, the sweep |
| `stops.rs` | containers that write into a folder and their namespace dependents; stop, start and the journal |
| `helper.rs` | the helper image and `docker run`, the stream hashing, the helper sweep |
| `walk.rs`, `archive.rs` | inside the helper: the parallel walk, and the tar and zstd writer |
| `extract.rs` | inside the helper: unpacking, applying metadata, the exchange and the removal |
| `config_archive.rs` | writes and unpacks `holo.tar.zst` as the user, and maps stack paths |
| `manifest.rs` | the manifest, run folders, `latest`, the UTC time stamp |
| `run.rs` | one backup run: lock, journal recovery, sweeps, order, parallelism, signals |
| `restore.rs` | one restore: checks, config, apps |
| `verify.rs` | `ls` and `verify` |

`holo-docker` gets one public, read-only module, `view.rs`. Its entry point is `pub fn backup_view(config: &Config) -> Result<Vec<StackView>>`:

```text
StackView   { name, root, services: Vec<ServiceView>, compose: Result<Vec<ComposeService>> }
ServiceView { name, dir, enabled }
ComposeService { name, backup_labels: BTreeMap<String,String>, binds: Vec<Bind>, volumes: Vec<String> }
Bind { source, read_only }
```

- It resolves each stack as `holo docker config` does, but logs only at debug. It still regenerates the stack's generated Compose files, and the spec says so.
- It keeps only `holo.backup.*` labels, binds and named-volume names. The resolved JSON, which may hold secrets, never leaves `holo-docker`.
- A stack that doesn't resolve gives `Err` in `compose`; D6 says what happens then.

**Alternative:** put the modules in `holo-docker`. Rejected: that would add three heavy dependencies to `holo-update`, which uses `holo-docker`.

**The lock.** `holo-config` gets a public guard over `backup.lock` next to the config file, taken with `File::try_lock` as `lock.rs` does, opened `O_CLOEXEC`.
- Backup and restore hold it for their whole run.
- `holo update` holds it too, and the binary it hands off to takes it again.
- When the lock is held, each fails at once with "a backup or restore is running". `--check` doesn't take it.

### D2. Apps and their data

- An app is one holo service, and its data is `<data_dir>/<name>`. The app folder itself must be a real directory, so the helper cannot escape the data tree through a link at its root.
- Each archive's first member is `./`, the app folder itself, with its owner, mode, times and extended attributes. All other member paths are relative to it, so `zstd -d < plex.tar.zst | tar -x -C /opt/plex` works without holo.
- An app without a folder gets a note and no archive, and disabled services are backed up.
- The coverage warnings come from the view, once per run: each named volume, and each bind source under `data_dir` outside every app folder. A note lists the visible folders in `data_dir` that belong to no service. holo compares paths as written and resolves possible aliases. If a path cannot be read, holo uses it as written.

### D3. Consistency: snapshot, else a stop per app, else `--live`

**A snapshot is usable when all of these hold.** holo checks them as the user before any change, and the first check that fails is named in a note:
- `statfs` gives the btrfs magic;
- the inode of `data_dir` is 256;
- the user owns `data_dir`;
- `btrfs` is on `PATH`;
- `/proc/self/mountinfo` shows `user_subvol_rm_allowed` for the longest mount point that is a prefix of the canonical `data_dir`.

**With a snapshot:**
- holo runs `btrfs subvolume snapshot -r <data_dir> <data_dir>/.holo-snapshot-<time>` as the user. If that fails, holo notes the error and falls back to the stop per app.
- Each app is read from `<snapshot>/<name>`.
- At the end holo runs `btrfs property set -ts <snapshot> ro false`, then `btrfs subvolume delete <snapshot>`. It reports their diagnostics after both commands finish.
- The snapshot holds the state after a power cut, and the README says so.
- **An app folder that is a mount point, or a subvolume root of its own** (inode 256, or `st_dev` different from `data_dir`), is empty in the snapshot. That app uses the stop per app, with a note.
- **A deeper subvolume** shows up in the snapshot as an empty placeholder folder with inode 2. The walker checks that before anything else and fails the app, naming the path.

**Without a snapshot: the stop per app.**
- **Which containers stop:** every running container with a writable bind of the app folder or a path in it.
  - holo finds them with `docker ps -q` and `docker inspect --format` that prints only the ID, the name, `.Mounts`, `.HostConfig.NetworkMode` and the `holo.backup.stop` label, never `Env`.
  - A container labelled `holo.backup.stop: "false"` isn't stopped.
  - Containers whose network mode is `container:<id>` of a stopped container are stopped first and started after it, because they lose their network otherwise.
  - A container that binds all of `data_dir` or a parent gets one warning per run and stays running.
- **Order:** stop, archive, then `docker start` on the same IDs, the providers before their dependents.
- **One app at a time in this mode,** so a container shared by two apps is never started while another app still reads, and each app's downtime is as short as possible.
- **The walker crosses btrfs subvolumes in the live tree.** It reads mount points from the helper's `/proc/self/mountinfo`, warns about each, and archives mounted folders empty.

**`--live`** makes no snapshot and stops nothing. The manifest records each app's mode: `snapshot`, `stopped` or `live`.

### D4. The helper container

- **Image.** If `holo-helper:empty` is missing, holo makes it once by feeding an empty tar to `docker import - holo-helper:empty`. Task 1 checks this first; if it fails, the design falls back to a digest-pinned `busybox` image with the same flags.
- **Run flags:**

  ```text
  docker run --rm -i --pull never --log-driver none --network none --read-only
    --user 0:0 --cap-drop ALL --security-opt no-new-privileges
    --label holo.helper=1 --name holo-helper-<pid>-<n>
    -v <exe>:<exe>:ro --entrypoint <exe> holo-helper:empty __helper <op> …
  ```

  - `--log-driver none` keeps Docker from also storing the archive stream in the container log.
  - Mounts use the same path inside and outside, so the fake `docker` of the tests can run the helper directly.
- **Capabilities:**

  | Operation | Mount | Capabilities added |
  |---|---|---|
  | `archive` | the app folder, or its snapshot copy, read-only | `DAC_READ_SEARCH` |
  | `extract` | `data_dir`, writable | `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `SETFCAP` |
  | `exchange`, `remove` | `data_dir`, writable | `DAC_OVERRIDE`, `FOWNER` |
- **Data on stdio.**
  - `archive` writes the compressed stream to stdout. holo hashes it with SHA-256 on its own thread, while it writes the 0600 file as the user.
  - `extract` reads from stdin.
  - The helper never mounts `backup_dir`.
- **The result line.** The archive operation's last stderr line is `holo-helper-result {json}`, with counts, bytes written, skipped specials and warnings. holo checks the byte count against what it received, parses the line, and reports the helper warnings.
- **Starting it.** `holo __helper` is dispatched before the config loads.
- **A binary that can't run.** Exit 255 with `exec <exe>: no such file or directory` on stderr, which task 1 measured, maps to "the backup helper could not run holo; use the static release binary". Any other failure shows Docker's own error.
- **Leftovers.** Each backup and restore except a dry run first kills containers labelled `holo.helper=1` that an earlier run left behind.

### D5. Format and speed

- **Format.** GNU tar headers, with PAX records for extended attributes and exact access and modification times, written with the `tar` crate. Sparse files use the GNU sparse format, as `append_file` writes it. zstd compresses at level 3, with a frame checksum. GNU tar and `zstd` read the result; a test runs them on it.
- **Workers.** With `h` helpers running at once:
  - `h` is 3 for snapshot and live runs on hosts with 4 CPUs or more, and 1 otherwise;
  - each helper uses `max(1, available_parallelism / h)` walk threads and zstd workers, capped at 64 so the read-ahead budget can cover every walk thread.
- **Walking.** `walk.rs` uses `ignore::WalkBuilder`:
  - with `standard_filters(false)` and no symlinks followed;
  - not with `same_file_system`, because btrfs subvolumes differ in `st_dev`;
  - an entry filter applies the app's rules, the mount-point skip and the inode-2 check.
- **Reading ahead.** Walk threads read files of up to 1 MiB into memory. A queue bounded at 64 MiB of buffered content feeds one writer thread. The writer streams larger files itself.
- **Files that change while read.** The writer writes exactly the size in the header: it pads with zeros or stops early, warns with the path, and counts it in the result. That matches GNU tar's "file changed as we read it".
- **Other entries:**
  - hard links: a device and inode map, with later links written as link entries;
  - extended attributes and ACLs: read with rustix `llistxattr` and `lgetxattr` for files, folders and symbolic links;
  - sockets are skipped and counted, and FIFOs and devices are skipped with a warning.
- **Excluded folders** are written as empty folder members with their metadata, and only their contents are left out. A bind source inside them then still exists after a restore.
- **A file of the stack** that the user can't read is skipped with a warning, and the manifest lists it. One container-written file then doesn't fail every run.

**Alternatives:**
- gzip: one thread, about one fifth of the speed.
- Plain tar: two to three times larger.
- No crate writes one tar on several threads, because the format is a single sequential stream.

### D6. Rules

- **`<stack>/<name>/backup.toml`** is optional, with `skip = <bool>` and `exclude = [<string>, …]`. Unknown keys and wrong types are errors.
- **Labels**, from the view:
  - `holo.backup.skip: "true"` and `holo.backup.exclude` (one pattern per line) count for the app whose folder the Compose service binds. A labelled service that binds no app folder, or several, fails the run before any change, naming the service.
  - `holo.backup.stop: "false"` is per container and read from the container (D3).
  - Labels of disabled services aren't in the view; a note says only `backup.toml` applies to them.
- **A stack that doesn't resolve** gets a warning naming the stack and the error. Its apps are still backed up, with `backup.toml` rules only, and the manifest records that its labels weren't read.
- **Merge.** Excludes are the union of the file, the labels and `--exclude`. `skip` from the file or a label skips the app, and an address on the command line overrides it, with a note.
- **Syntax.** `.gitignore` syntax relative to the app folder, through `ignore::gitignore::GitignoreBuilder`:
  - a pattern without `/` matches at any depth;
  - a leading `/` anchors it, and a trailing `/` matches only folders;
  - `**` works, and so does `!`, though not under an excluded folder (README);
  - patterns are checked before any change, and the manifest records each with its source.

### D7. Run folder and manifest

- **Name.** `YYYYMMDDTHHMMSSZ` in UTC, from a civil-date function. The folder is `<name>.partial` while it is written.
- **Order:**
  1. take the lock, recover the journal, sweep helpers and stale snapshots, then plan;
  2. `holo.tar.zst`;
  3. the snapshot;
  4. the apps;
  5. the snapshot delete;
  6. `manifest.toml`;
  7. rename and sync.
- **A failed app.** Its partial archive is deleted, the manifest records `status = "failed"` with the error, the other apps go on, and holo exits 1.
- **ENOSPC** ends the run at once: no further app, the guard cleans up, the folder stays `.partial`, and holo exits 1.
- **Modes and checks.** Folders are 0700 and files 0600. holo refuses a `backup_dir` inside `data_dir`, a stack or the config folder. An interrupted run stays `.partial`, is listed as incomplete, is refused by restore, and is never deleted.
- **`latest`** is the newest run with a final name. An address naming a failed app is refused. A whole-run or apps-only restore skips failed apps, warns for each, and exits 1 after restoring the rest.
- **The manifest** holds:
  - `format = 1`, the holo version, the time, the host and `data_dir`;
  - the backed-up host's `stacks_dir` and whether it was the default, and its owner `uid` and `gid`;
  - each stack's name and path, and its path relative to `stacks_dir` when it was under it;
  - each archive's kind, name, stack, mode, sha256, size, bytes read, files, warning count, rules with sources, skipped stack files, status and error.

  App names are checked as DNS labels when read, and stack names follow the registry rules. A newer `format` is refused.

### D8. Cleanup after errors, signals and kills

- **The guard** of a run owns the snapshot, the stopped container IDs and the running helpers. Every exit path:
  1. kills the helpers;
  2. deletes the snapshot;
  3. starts the containers, providers first.
- **Signals.** A `signal_hook::iterator` thread waits for SIGINT, SIGTERM and SIGHUP. On one, it runs `docker kill` on the running helpers by name, which ends their streams, and sets a flag. The main thread sees the broken stream and the flag, the guard cleans up, and holo exits 130. Every child process runs in its own process group, so a Ctrl-C at the terminal reaches only holo.
- **The journal.** `backup-stopped`, next to the config file with mode 0600, lists the IDs before the stop and goes away after the start. Before planning a backup or restore, holo tries every ID and skips containers that no longer exist. It keeps only the failed IDs if any start fails. Dry runs leave the journal and containers alone. During a restore it also records the app, so the recovery can report an unfinished exchange.
- **Stale snapshots.** Under the lock, after journal recovery and the helper sweep, backup and restore remove any `.holo-snapshot-<time>` subvolume roots in `data_dir` whose name carries a run time (`YYYYMMDDTHHMMSSZ`), so a subvolume holo didn't make is never taken. This applies to any btrfs `data_dir`, even when holo cannot take a new snapshot. Dry runs only report the snapshots, and warn when `btrfs` is missing. Otherwise a missing `btrfs` or a failed removal stops the command before planning.
- **Stale restore folders.** `.<name>.restore-*` and `.<name>.replaced-*` folders are reported with a note and never deleted automatically.
- **A failed snapshot delete** leaves the archives valid. holo exits 1 and prints both `btrfs` commands.

### D9. Restore

**Selection:**
- `<run>` is `latest`, a run name in `backup_dir`, or a path.
- With no address, holo restores the config and stacks, then each app with a completed archive.
- `--apps` restores only apps with completed archives.
- Both scopes warn for each failed app and exit 1 after restoring the rest.
- Addresses restore only those apps.
- `--config` restores only the config and stacks.

**Checks before applying the restore plan:**
- every needed archive's SHA-256;
- free space;
- every address: it must be in the run, not failed there, and registered, or in the run's stacks when the config is restored in the same command;
- refuse an app folder that is or contains a mount point or is a subvolume root.

The `data_dir` of the checks is the restored config's when the config is restored in the same command, else the current one.

**Config and stacks,** natively as the user:
- **The config.** `config.toml` and `env.toml` (0600) go to the current config path. The archived copy is parsed first.
- **Stack paths.** A stack recorded with a path relative to a default `stacks_dir` goes under the current default `stacks_dir`, unless the restored config sets `stacks_dir`. Other stacks keep their absolute path, and `[stacks]` is rewritten.
- **What exists already.** Skip identical files and stacks with a note. Ignore entries recorded as skipped and unreadable live entries in stack comparisons. Preserve archived stack folder modes. Use `--overwrite-config` to replace a different config or stack and keep the old copy as `<path>.replaced-<time>`.
- **Afterwards,** holo lists `hostname`, `public_ip`, `lan_ip`, `uid`, `gid`, `docker_gid` and `data_dir` to check.

**An app:**
1. `extract` into `<data_dir>/.<name>.restore-<time>` while the app runs:
   - it refuses absolute and `..` members itself, before the `tar` crate sees them;
   - it writes contents with `unpack_in`, with ownership and permissions off;
   - it applies owner, mode, extended attributes and exact times to files and links as it unpacks them. It applies folder metadata deepest first after extraction and applies the `./` metadata to the new folder last. It skips `security.selinux`.

   A failure removes the new folder and changes nothing else.
2. Stop every running container that binds the folder or a path in it, plus its namespace dependents, whatever their `stop` label. A bind keeps the old folder until the container restarts.
3. `exchange` swaps the two folders in one `renameat2` with `RENAME_EXCHANGE`, through rustix's `renameat_with`. Then it renames `.<name>.restore-<time>`, which now holds the old data, to `.<name>.replaced-<time>`. With no live folder, it is a plain rename.
4. Start the same containers.
5. With `--discard-old`, `remove` deletes the old folder.

Steps 2 to 4 sit under the guard and the journal. The order is the config first, then the apps in name order. Restore never runs `up`.

**Owners on another host.** Owners are restored as their recorded numbers, with one remap. The manifest records the backed-up host's owner: its `uid` and `gid` preferences, or the backing-up user's IDs where they are unset.
- **The target owner** is the current config's `uid` and `gid` when it sets them before the restore, else the restoring user's IDs.
- **When they differ,** `extract` maps every file owned by the old UID to the new UID, and the old GID to the new GID. Root and all other owners stay. holo notes the mapping.
- **When the config is restored in the same command,** holo writes the target `uid` and `gid` into the restored config with a note. This includes a byte-identical config whose IDs differ from the target once environment overrides are ignored.

### D10. Secrets and safety

- holo prints names, sizes and counts, never file contents.
- The `docker inspect` format prints no `Env`, and the resolved JSON stays in `holo-docker`.
- Archives are 0600. `holo.tar.zst` contains `env.toml`.
- The helper mounts its source read-only for `archive`, and `data_dir` writable only for `extract`, `exchange` and `remove`.
- Config archive members must match `config/config.toml`, `config/env.toml` or `stacks/<index>/**`.

### D11. Tests

- **Unit tests:**
  - rules and `.gitignore` matching;
  - the snapshot checks on `mountinfo` text;
  - the manifest round trip, a newer format and invalid names;
  - the time stamp;
  - path mapping;
  - the walker's inode-2 and mount-point checks;
  - a changed file size;
  - a round trip in a temporary folder of files, folders, symbolic links, hard links, a sparse file, modes, exact times, a user extended attribute on a file and a folder, and the top folder's mode (ownership and ACLs only as root);
  - refused absolute and `..` members;
  - GNU `tar` and `zstd` reading an archive, when both are installed.
- **End-to-end tests** in `crates/holo/tests/backup.rs`:
  - The fake `docker` models containers, mounts, network modes, labels, `ps`, `inspect`, `stop`, `start`, `kill`, `import`, `image inspect` and `run`, which runs the helper with the same arguments and stdio. The fake `btrfs` copies folders.
  - Debug builds read `HOLO_TEST_SNAPSHOT=1` to skip the filesystem checks.
  - Each task lists its cases.
- **Real checks,** each after asking the maintainer:
  - task 1, on Docker before the archive code;
  - before task 8, the btrfs sequence on the test server;
  - task 13.2, a release-build round trip with throughput.

## Risks / Trade-offs

- **[A snapshot is the state after a power cut.]** → Databases recover through their journals, and every app shares the same moment. The README says so.
- **[New code handles data as root.]** → Members are checked before unpacking, links are never followed, and the archive helper mounts read-only. Round-trip tests cover the metadata.
- **[Every run is a full copy.]** → The README says to prune old runs. `--dry-run` shows the free space, and ENOSPC ends the run cleanly.
- **[A stack that doesn't resolve loses its label rules for that run.]** → A loud warning and a manifest flag. Rules that must always hold belong in `backup.toml`.

## Migration Plan

Nothing to migrate, because stacks deploy the same way. To use snapshots, the user makes `data_dir` a btrfs subvolume they own, adds `user_subvol_rm_allowed` to its mount options, and installs `btrfs-progs`. The README shows how.
