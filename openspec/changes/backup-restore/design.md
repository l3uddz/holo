# Design

## Context

See proposal.md for the motivation. The current state that shapes the approach:

- **Config files.** The config file lives at `$HOLO_CONFIG`, else at `$XDG_CONFIG_HOME/holo/config.toml`, else at `~/.config/holo/config.toml`. `env.toml` sits next to it with mode 0600. Changes to both files run one at a time under the lock in `holo-config/src/lock.rs`.
- **Stacks.** A stack is a registered folder, and its services live at `<stack>/<name>/compose.yml`. Service names are DNS labels and unique across registered stacks.
- **App data.** Every template and `holo docker new` put an app's data at `${HOLO_DATA_DIR}/<name>`, and containers usually run as `HOLO_UID:HOLO_GID`. Third-party images may still write files as root or other users. One example is a root-owned `config.toml` in an app folder.
- **How holo runs today.** holo runs as a normal user in the `docker` group. It drives `docker` and `docker compose` as subprocesses (`exec.rs`) and never talks to the Docker API.
- **The resolved Compose configuration.** `Deployment::resolved` reads it as JSON. It regenerates `compose.auto*.yml` as a side effect, as `holo docker config` does. `mounts::bind_sources` and `labels::autoheal_targets` already read binds and labels from it. Nothing in it links a Compose service to the holo service folder it came from.
- **Dependencies.** The workspace has `tar` 0.4 (without default features), `flate2`, `rustix` with `fs`, and `sha2`. It has no time crate. `unsafe_code` is forbidden.
- **The maintainer's host.** `data_dir` is the top-level subvolume of its own btrfs filesystem, owned by the user. The stacks live on ext4. `btrfs-progs` is installed. The mount lacks `user_subvol_rm_allowed`.

The kernel rules that the snapshot design relies on are in `fs/btrfs/ioctl.c`:
- **Creating a snapshot** needs the caller to own the source subvolume root, or to hold `CAP_FOWNER`.
- **Deleting a subvolume** without `CAP_SYS_ADMIN` needs the mount option `user_subvol_rm_allowed`, plus write and search permission on the subvolume's root folder. A read-only subvolume refuses that write check with `EROFS`, so a user must clear the read-only flag first. The owner may do that.

## Goals / Non-Goals

**Goals:**
- One design that is consistent on btrfs, and still consistent, with a short stop per app, everywhere else.
- No root and no `unsafe` in holo. Root is used only inside the helper container.
- As fast as the disk allows on large files and on millions of small files.
- Every failure path brings stopped containers back and deletes the snapshot.

**Non-Goals:** see the proposal. Also, this design adds no `--jobs` or `--level` option. The defaults below are fixed until a host shows a need.

## Decisions

### D1. A new crate `holo-backup`, with a narrow view from `holo-docker`

`holo backup` and `holo restore` are new built-in commands. They bring the heavy dependencies `zstd`, `ignore` and `signal-hook`. So they get their own crate, as AGENTS.md asks of a command.

`holo-backup` has these modules:

| Module | Job |
|---|---|
| `lib.rs` | `BackupArgs`, `RestoreArgs`, `HelperArgs`, `run_backup`, `run_restore`, `run_helper` |
| `apps.rs` | builds the list of apps and the coverage warnings from the view |
| `rules.rs` | reads `backup.toml`, the labels and `--exclude`, and merges them into the rules of each app |
| `snapshot.rs` | checks whether a snapshot is usable, runs the `btrfs` commands, sweeps stale snapshots |
| `stops.rs` | finds the containers that write into a folder, stops and starts them, and keeps the journal |
| `helper.rs` | the `docker run` command line of the helper, and the local helper image |
| `archive.rs` | runs inside the helper: the parallel walk, the tar and zstd writer, extended attributes and hard links |
| `extract.rs` | runs inside the helper: safe unpacking, and the folder swap and removal |
| `config_archive.rs` | writes and unpacks `holo.tar.zst` as the user, and maps stack paths on a new host |
| `manifest.rs` | the manifest format, the run folders, `latest`, and the UTC time stamp |
| `run.rs` | one backup run: the lock, the signal flag, the order of the steps, and the parallel apps |
| `restore.rs` | one restore: checks, then the config, then the apps |
| `verify.rs` | `holo backup ls` and `verify` |

`holo-docker` gets one new public module, `view.rs`. It is read-only and holds a single entry point:

```text
pub fn backup_view(config: &Config) -> Result<Vec<StackView>>
StackView { name, root, services: Vec<ServiceView>, resolved: Result<serde_json::Value> }
ServiceView { name, dir, enabled }
```

It reuses `Stack::open`, `services_strictly` and `Deployment::resolved`. Disabled services are listed, but they're missing from `resolved`. Exposing `Stack` or `Deployment` themselves would widen the crate's API far more.

**Alternative:** modules inside `holo-docker`, as `holo stack` lives there. Rejected: they would add three heavy dependencies to every user of `holo-docker` (`holo-update` depends on it), and that crate is already the largest.

**Locks.** `holo-config` gets `pub fn backup_lock_path(config: &Path)`, which gives `backup.lock` next to the config file. Backup and restore take an exclusive non-blocking `flock` on it through rustix, which is safe. `holo update` takes it too and holds it until it finishes, so the binary can't change under a running helper. When the lock is held, each fails at once with "a backup or restore is running".

### D2. What an app is, and its data

- An app is one holo service, and its data is the folder `<data_dir>/<name>`. Each archive member's path is relative to that folder, so `zstd -d < plex.tar.zst | tar -x -C /opt/plex` works without holo.
- An app without that folder gets a note and no archive. autoheal is one example.
- Disabled services are backed up, because their data matters.

**Coverage warnings** come from the resolved configuration, once per run:
- each named volume;
- each bind source under `data_dir` that lies inside no app folder.

A note lists the visible folders in `data_dir` that belong to no service, such as a `containerd` folder.

Paths are compared after `canonicalize`, because `bind_sources` compares the path text.

**Alternative:** take an app's data from the bind sources of its Compose services. Rejected: the resolved configuration can't tell which holo service a Compose service came from.

### D3. Consistency: one snapshot, else a stop per app, else `--live`

**The snapshot is usable when all of these hold.** holo checks them as the user, before anything changes, and the first one that fails is named in a note:

1. `data_dir` is on btrfs: `statfs` returns the magic `0x9123683E`, through rustix's safe `statfs`.
2. `data_dir` is a subvolume root: its inode number is 256.
3. The current user owns `data_dir`.
4. `btrfs` is on `PATH`.
5. The mount options of the filesystem that holds `data_dir` include `user_subvol_rm_allowed`. holo finds them in `/proc/self/mountinfo`, at the longest mount point that is a prefix of the canonical `data_dir`.

**With a snapshot.** These are the steps, all run as the user:

1. `btrfs subvolume snapshot -r <data_dir> <data_dir>/.holo-snapshot-<time>`.
2. Each app is archived from `<snapshot>/<name>`.
3. `btrfs property set -ts <snapshot> ro false`, then `btrfs subvolume delete <snapshot>`.

The snapshot captures every app at the same moment. That is the state after a power cut, which databases recover from with their journals. The README says so.

**An app folder that is its own subvolume, or a separate mount** (its `st_dev` differs from `data_dir`'s, or its inode is 256), is empty in the snapshot. That app falls back to the stop per app described below, with a note. A subvolume deeper inside an app shows up in the snapshot as an empty folder with inode 2. The helper fails that app and names the path, so nothing is lost silently.

**Without a snapshot, holo stops per app.**
- **Which containers stop:** every running container that has a writable bind whose source is the app folder or a path inside it. holo finds them with `docker ps -q` and `docker inspect --format`, a format that prints only the ID, `.Mounts` and the one label it needs, never `Env`.
- **Not stopped:** a container labelled `holo.backup.stop: "false"`. holo reads the label from the container.
- **Mounts of all of `data_dir` or a parent:** holo warns and doesn't stop those containers.
- **Order:** stop, archive, `docker start` with the same IDs. A start needs no valid Compose file and recreates nothing. Dockflare's tunnel container binds no app folder, so routes stay up.

**`--live`** reads the live folders and stops nothing. The manifest records each app's mode as `snapshot`, `stopped` or `live`.

**Alternatives:**
- A tiny crate with the two ioctls and an `unsafe` exception.
- The `btrfs-uapi` crate, which needs libclang to build and brings about 70 crates.
- `sudo btrfs`.

The maintainer chose the `btrfs` CLI as the user.

### D4. The helper container

- **Image.** holo makes a local image from an empty tar, `docker import - holo-helper:empty`, with the tar fed on stdin, unless the image exists already. The image holds no files and pulls nothing. The holo binary is the only program in it, mounted read-only at its own canonical host path.
- **Base flags** of every helper:

  ```text
  docker run --rm -i --pull never --log-driver none --network none --read-only
    --user 0:0 --cap-drop ALL --security-opt no-new-privileges
    --name holo-helper-<pid>-<n> --entrypoint <exe> holo-helper:empty __helper <op> …
  ```

  `--log-driver none` matters. Without it, Docker would also store every byte of the archive stream in the container log under `/var/lib/docker`.
- **Mounts** use the same path inside and outside, so the fake `docker` of the tests can run the helper directly.
- **Capabilities** by operation:

  | Operation | Mount | Capabilities added |
  |---|---|---|
  | `archive` | the app folder, read-only | `DAC_READ_SEARCH` |
  | `extract` | `data_dir`, writable | `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `SETFCAP` (no `MKNOD`: devices are never archived) |
  | `swap` and `remove` | `data_dir`, writable | `DAC_OVERRIDE`, `FOWNER` |
- **Data travels on stdio.** `archive` writes the compressed stream to stdout. holo reads it, hashes it with SHA-256, and writes it as the user into the 0600 file in the run folder. `extract` reads the stream from stdin. The helper never gets write access to `backup_dir`, and the archives are always owned by the user.
- **The helper's result.** Its last stderr line is `holo-helper-result {json}`, with the file and byte counts, the skipped special files and the warnings. holo parses that line and shows every other stderr line as a detail of the app's step.
- **Entry point.** The hidden subcommand `holo __helper` is dispatched before the config loads, because the container has no `HOME`.
- **Failures.** If the helper can't start, `docker run` exits 125 to 127. That happens with a dynamically linked holo built from source. holo then fails with "the backup helper could not run holo; use the static release binary".

**Alternatives:**
- A GNU tar image: a pulled image, and the exclude rules would follow GNU tar.
- Running holo with sudo: changes `HOME` and the config path.

### D5. Format and speed

- **Format.** tar with PAX headers, written by the `tar` crate and compressed with the `zstd` crate's `zstdmt` feature, at level 3, with as many workers as `available_parallelism`. GNU tar and `zstd` can read the result.
- **The walk.** `ignore::WalkBuilder` walks the folder:
  - with `standard_filters(false)`, `same_file_system(true)` and `follow_links(false)`;
  - in parallel, on as many threads as `available_parallelism`;
  - with an entry filter that applies the app's exclude rules.

  The walk threads read each regular file up to 1 MiB into memory. A bounded queue of 256 entries feeds a single writer thread. The writer streams larger files itself. This keeps the disk busy on trees of small files while the memory stays bounded.
- **Metadata.**
  - **Hard links:** the writer keeps a map from device and inode to the first member path, and writes later links as link entries.
  - **Extended attributes and ACLs:** read with rustix's safe `listxattr`/`getxattr`, and written as `SCHILY.xattr.*` PAX records. ACLs are the `system.posix_acl_*` attributes.
  - **Sparse files:** the `tar` crate's builder handles them, and that is on by default.
  - **Sockets** are skipped and counted. **FIFOs and devices** are skipped with a warning.
  - **Mount points** inside the folder aren't crossed. Each one gets a warning.
- **Parallel apps.** holo runs up to 3 helpers at the same time, in app name order. On a host with fewer than 4 CPUs it runs one at a time. Step lines name the app, so interleaved output stays readable.
- **Restore** unpacks with the `tar` crate. It turns on unpacking of ownership, permissions and extended attributes, which needs the `tar` crate's `xattr` feature. zstd decoding is fast on one thread.

**Alternatives:**
- gzip through `flate2`: about one fifth of the speed on one thread.
- Plain tar: fast, but archives two to three times larger.
- No crate writes one tar from several threads, because the format is sequential. Compression is the CPU cost, and zstd spreads it over threads.

### D6. Rules: exclusions and opt-outs

- **`<stack>/<name>/backup.toml`** is optional. It holds `skip = true|false` and `exclude = ["pattern", …]`. An unknown key is an error.
- **Labels in the resolved configuration:**
  - `holo.backup.skip: "true"`;
  - `holo.backup.exclude`, with one pattern per line;
  - `holo.backup.stop: "false"`. This one is per container and read from the running container, as D3 says.
- **Which app a label belongs to.** A Compose service's `skip` and `exclude` labels count for the app whose folder that service binds into. A labelled service that binds into no app folder, or into several, is an error that names it. Labels of disabled services are missing from the resolved configuration, so only `backup.toml` applies to them, and a note says so.
- **`--exclude <pattern>`** applies to every app in this run.
- **Merge.** The exclude patterns are the union from all three places. `skip` from either the file or the label skips the app. An address named on the command line still overrides `skip`, with a note.
- **Syntax.** The patterns use `.gitignore` syntax relative to the app folder, through `ignore::gitignore::GitignoreBuilder`:
  - a pattern without `/` matches at any depth;
  - a leading `/` anchors it;
  - a trailing `/` matches only folders;
  - `**` works, and so does `!` to put a path back.

  Patterns are checked before anything stops or any snapshot is made.
- **The manifest records** each pattern with its source.

### D7. Run folder and manifest

- **Name.** A run is named `YYYYMMDDTHHMMSSZ` in UTC, from a small civil-date function. While it is written, the folder is `<name>.partial`.
- **Order of a run:**
  1. `holo.tar.zst`;
  2. the snapshot, if usable;
  3. the apps;
  4. the snapshot is deleted;
  5. `manifest.toml` is synced;
  6. the folder is renamed to its final name and the parent folder is synced.
- **Failures.** A failed app doesn't stop the others. The manifest records it as failed, with the error, and holo exits 1. An interrupted run stays `.partial`. `ls` shows it as incomplete, `restore` refuses it, and holo never deletes it.
- **Modes.** Folders are 0700 and files 0600. holo refuses a `backup_dir` that is inside `data_dir`, a registered stack, or the config folder.
- **`latest`** is the newest run that has a final name.
- **The manifest** holds:
  - `format = 1`, the holo version, the time, the host (the `hostname` preference, else the kernel's node name) and `data_dir`;
  - the stacks, each with `path` and whether it was under `stacks_dir` at the time;
  - for each archive: kind, name, stack, mode, sha256, compressed and read bytes, files, rules, status and error.

  A manifest with a newer `format` is refused.

### D8. Cleanup after errors, signals and kills

- **One guard per run** owns the snapshot and the stopped container IDs. Every exit path deletes the snapshot and starts the containers.
- **Signals.** `signal-hook` sets a flag on SIGINT, SIGTERM and SIGHUP. When the flag is set, holo:
  1. runs `docker kill` on its running helpers by name, because PID 1 in a container ignores SIGINT;
  2. lets the guard clean up;
  3. exits 130.
- **The journal.** `backup-stopped`, next to the config file with mode 0600, lists the IDs before holo stops them and is removed after they start again. Each backup and restore checks it after taking the lock. If it exists, holo starts the listed containers with a note before doing anything else. That covers SIGKILL and a reboot, which leave `unless-stopped` containers down.
- **Stale snapshots.** Each backup also deletes `<data_dir>/.holo-snapshot-*` subvolumes left by an earlier run, with a note. The lock makes that safe.
- **A failed snapshot delete** leaves the archives valid. holo exits 1 and prints the two `btrfs` commands to run.

### D9. Restore

**Which run.** `<run>` is `latest`, a run name in `backup_dir`, or a path to a run folder. Before any change, holo:
1. checks every needed archive's SHA-256 against the manifest;
2. checks the free space of `data_dir` (`statvfs`) against the read bytes of the apps;
3. checks every address. An app must exist in the run, and its service must be registered, or be in the run's stacks when the config is restored in the same command.

**Config and stacks** are unpacked natively as the user. They are restored when no address is given, or with `--config`.
- **`config.toml` and `env.toml`** go to the current config path. The archive copy is parsed as a config first.
- **A stack** goes back to its recorded path. If it was under `stacks_dir`, and `stacks_dir` has no explicit value in the restored config, holo moves its path under the current default `stacks_dir`. `[stacks]` is rewritten to the new paths.
- **What is already there:**
  - An identical file or stack folder is skipped with a note.
  - A different one is refused, unless `--overwrite-config` is given. Then the existing one is renamed to `<path>.replaced-<time>`.
- **At the end** holo lists the preferences to check on a new host: `hostname`, `public_ip`, `lan_ip`, `uid`, `gid`, `docker_gid` and `data_dir`.

**An app** is restored in these steps:
1. `extract` into `<data_dir>/.<name>.restore-<time>` while the app still runs. A failure there removes the new folder and changes nothing else.
2. holo stops every running container that binds the app folder or a path inside it. That includes containers labelled `stop: "false"`, because a bind keeps pointing at the old folder until the container restarts.
3. `swap` renames `<name>` to `.<name>.replaced-<time>` and the new folder to `<name>`.
4. holo starts the same containers again.
5. With `--discard-old`, `remove` deletes the old folder.

Steps 2 to 4 sit under the same guard and journal as a backup. An app folder that is a mount point is refused before anything changes.

**Order and limits.** The config is restored first, then the apps in name order. Restore never runs `up`; it ends with a hint to run `holo docker up`. Owners are restored as their recorded numbers.

### D10. Secrets and safety

- **What holo prints:** names, sizes and counts, never file contents. The config archive contains `env.toml`, so it is 0600 like every archive.
- **The `docker inspect` format** of D3 prints no `Env`. The helper's command line carries only paths, patterns and IDs.
- **Unpacking checks:**
  - a member path that is absolute or contains `..` is refused;
  - links are never followed;
  - the `tar` crate's `unpack_in` checks parents and hard-link targets;
  - config archive members must match `config/config.toml`, `config/env.toml` or `stacks/<index>/**`.
- **Unreadable files.** A stack file that the user can't read fails the config archive and names the file. Nothing has stopped at that point, because `holo.tar.zst` comes first.

### D11. Tests

- **Unit tests:**
  - rule merging and `.gitignore` matching;
  - the snapshot checks on parsed `mountinfo` text;
  - the manifest round trip and the refusal of a newer format;
  - the civil date;
  - path mapping;
  - unpacking: refused traversal, and a round trip of hard links, sparse files, modes and extended attributes in a temporary folder (ownership only when tests run as root);
  - the refused `backup_dir`.
- **End-to-end tests** in a new `crates/holo/tests/backup.rs`:
  - a fake `docker` models containers, mounts, labels, `ps`, `inspect`, `stop`, `start`, `kill`, `import`, `image inspect` and `run`. For `run`, it executes the helper with the same arguments and stdio.
  - a fake `btrfs` copies folders.
  - debug builds read `HOLO_TEST_SNAPSHOT=1` to skip the `statfs`, inode, owner and mount-option checks, as the debug-only test origins of the HTTP crates do.
  - The cases:
    - a full run;
    - one address;
    - the fallback order of stop, archive and start;
    - containers starting again after a helper failure and after SIGINT;
    - journal recovery;
    - a stale snapshot sweep;
    - `--live`;
    - `--dry-run` changing nothing;
    - excludes from all three places;
    - `skip`;
    - an unattributable label;
    - `ls` and `verify`;
    - an app restore swap;
    - a new-host restore into an empty `HOLO_CONFIG`;
    - the refusal over a different config;
    - `holo update` refused while the lock is held;
    - the plugin names `backup` and `restore` refused;
    - no secret in any output.
- **Real checks** before the PR is ready, with a release build on throwaway names, after asking the maintainer: the empty imported image runs the static binary; the capabilities are enough under AppArmor; a root-owned 0600 file and an ACL survive a round trip; the snapshot is created and deleted as the user with `user_subvol_rm_allowed`; the stop fallback works; and throughput on a large folder.

## Risks / Trade-offs

- **[`docker import` of an empty tar may not give a runnable image on some Docker versions.]** → Check it first on real Docker (task 1). If it fails, fall back to a digest-pinned `busybox` image and keep the same flags.
- **[The snapshot gives the state after a power cut, not a clean shutdown.]** → Databases recover through their journals, and the snapshot holds every app at the same moment. The README says so.
- **[The walker and the unpacker are new code that handles data as root.]** → The unpacker uses the `tar` crate's checked `unpack_in` and refuses absolute and `..` paths. The archive helper mounts its source read-only. Round-trip tests cover the metadata.
- **[Every run is a full copy, so `backup_dir` can fill up.]** → Retention is a non-goal. The README says to prune old runs. `--dry-run` prints the free space, and the run fails cleanly on ENOSPC, with the guard cleaning up.
- **[Parallel helpers compete for CPU with zstd's workers.]** → At most 3 helpers run at once, and the throughput check on real hardware confirms it.
- **[The label rule fails a run when a labelled service binds into several apps.]** → The error names the service. That is better than guessing which app a pattern belongs to.

## Migration Plan

Nothing to migrate: existing stacks deploy the same way. To use snapshots, the user:
1. makes `data_dir` a btrfs subvolume that they own;
2. adds `user_subvol_rm_allowed` to its mount options;
3. installs `btrfs-progs`.

The README shows these steps. Without them, backups use the stop per app.
