# Proposal: back up and restore a host

## Why

holo sets up a host, but it can't save it. The config, the `holo env` secrets, the stack files and the app data under `data_dir` live in different places. A lost disk or a bad app update loses them all. Issue #17 asks for `holo backup` and `holo restore`. The backup must be fast and consistent, keep one archive per app, and let the user leave out paths by pattern. A restore must bring back one app or the whole host.

This change delivers #17.

## What Changes

- **New command `holo backup create [<address>…]`.** One run writes a folder `<backup_dir>/<UTC time>/` with:
  - `manifest.toml`;
  - `holo.tar.zst`, which holds the config file, `env.toml` and the files of every registered stack;
  - `apps/<name>.tar.zst`, one per app, which holds `<data_dir>/<name>`.

  Without an address, the run covers every service of every registered stack. It always includes `holo.tar.zst`.
- **Consistency.**
  - When `data_dir` is a btrfs subvolume that the user owns, the host has the `btrfs` tool, and the mount allows a user to delete a subvolume, holo reads every app from one read-only snapshot of `data_dir`. It takes and deletes the snapshot with the `btrfs` tool as the user. Nothing stops.
  - Otherwise holo stops, per app, the containers that write into that app's folder, archives it, and starts them again.
  - `--live` reads the live folders and stops nothing.
- **Root access without root.** A short-lived helper container runs holo's own static binary as root, with no network, a read-only root filesystem and a few capabilities. It does the tar work. It reads files that any user owns, and it keeps owners, modes, ACLs, extended attributes, hard links and sparse files. holo itself keeps running as the user.
- **Speed.**
  - The archive is tar compressed with zstd on several threads.
  - Several threads walk the folder and read the files ahead of the writer.
  - holo archives several apps at the same time.
- **Exclusions and opt-outs,** merged from three places:
  - an optional `backup.toml` next to a service's `compose.yml`;
  - the Compose labels `holo.backup.exclude`, `holo.backup.skip` and `holo.backup.stop`;
  - `--exclude` on the command line.

  The patterns use the `.gitignore` syntax. `skip` leaves an app out. `holo.backup.stop: "false"` keeps one container running when holo would stop it.
- **New commands `holo backup ls` and `holo backup verify [<run>]`.**
- **New command `holo restore <run> [<address>…]`.**
  - It restores one app, several apps, or the whole run.
  - It unpacks an app next to its live folder, stops the containers that use the folder, swaps the folders, and starts those containers again.
  - It keeps the old folder as a hidden copy, or deletes it with `--discard-old`.
  - It restores owners exactly, and on a host whose user has another UID or GID it maps the old host's IDs to the new ones.
  - `--apps` restores every app without the config, and `--config` only the config and stacks.
  - On a new host it first restores the config, `env.toml` and the stacks. It refuses to replace an existing different config unless `--overwrite-config` is given, and then keeps the old files aside.
- **New preference `backup_dir`** (`HOLO_BACKUP_DIR`). Its default is `holo-backups` in the home folder, computed like `stacks_dir`.
- **`backup` and `restore` become built-in commands.** A plugin can no longer take these names.
- **`holo update` refuses to run while a backup or a restore runs,** so the binary that the helper uses can't change during a run.
- **Two texts still describe the old `core/` and `app/` folders.** The help line of `holo docker` and the OpenSpec project context are corrected.

## Capabilities

### New Capabilities

- `backup`: `holo backup create`, `ls` and `verify`. This covers:
  - what a run contains, and the run folder and manifest;
  - the snapshot, the stops and `--live`;
  - exclusions and opt-outs;
  - the helper container, safety and output.
- `restore`: `holo restore`. This covers:
  - restoring one app or all of them;
  - restoring the config and the stacks on a new host;
  - the old copy kept aside;
  - checks before any change.

### Modified Capabilities

- `cli`: the built-in commands now include `backup` and `restore`.
- `host-preferences`: the new key `backup_dir`, its default from `HOME`, and its `HOLO_BACKUP_DIR` variable.
- `updates`: `holo update` refuses to run while a backup or a restore holds the backup lock.

## Impact

- **A new crate, `holo-backup`,** owns the commands, the helper, the archive format, the manifest, the snapshot and the exclude rules.
- **`holo-docker`** exposes a narrow read-only view for it. That view gives the registered services with their data folders, and each stack's resolved Compose configuration.
- **`holo-config`** gets the new key and the path of the backup lock.
- **`holo-update`** checks the backup lock.
- **The binary** dispatches the new commands and a hidden helper entry point that runs without a config.
- **New dependencies:**
  - `zstd` with multithreading, which builds a C library. `deny.toml` must allow `BSD-2-Clause`.
  - `ignore` for the parallel walk and `.gitignore` patterns.
  - `signal-hook` to clean up after Ctrl-C.
- **Generated files and folders:**
  - the run folders in `backup_dir` (mode 0700), and their archives and manifest (mode 0600);
  - a short-lived `<data_dir>/.holo-snapshot-<time>` subvolume;
  - hidden `<data_dir>/.<name>.restore-<time>` and `.<name>.replaced-<time>` folders during and after a restore;
  - `backup.lock` and `backup-stopped` next to the config file.
- **Existing stacks deploy exactly as before.** Nothing in Compose generation changes, so there is no migration note. The README gets new sections for backup and restore, the host setup for snapshots, and the new preference. The roadmap entries for backup and restore are replaced.
- **Tests and the README** use a plugin named `backup` as an example. They move to another name.

## Non-goals

- Upload to remote storage, scheduling, retention and encryption. The README roadmap keeps them.
- Docker named volumes and bind mounts outside `<data_dir>/<name>`. holo names them in a warning but doesn't archive them.
- Restoring an app under a new name, and mapping owners other than the host's own `uid` and `gid`.
- Snapshots on filesystems other than btrfs, and snapshots taken as root.
- Rootless Docker, user-namespace remapping and remote Docker contexts.
