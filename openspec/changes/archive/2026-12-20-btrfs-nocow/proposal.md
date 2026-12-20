# Proposal

## Why

On hosts whose `data_dir` sits on btrfs with compression enabled (the layout in `docs/host-setup.md`), write-heavy SQLite and database files fragment rapidly into tens of thousands of extents under Copy-on-Write, causing slow queries and UI stalls. Setting the Linux `FS_NOCOW_FL` (`+C`, `nodatacow`) flag on a database directory before files are created lets new database, WAL, SHM, and vacuumed files inherit `+C` and overwrite blocks in place. Today holo has no declarative way for services or community templates to mark database directories as `nodatacow`, no check for existing Copy-on-Write files inside those directories, no safe opt-in migration command, and no way to keep `+C` across `holo restore`.

## Issue

Delivers [l3uddz/holo#532](https://github.com/l3uddz/holo/issues/532).

## What Changes

- Add the declarative Compose service label `holo.btrfs.nocow`, listing one or more absolute container directory paths (one per non-empty line, or `""` / `"none"` to turn it off in a local override). holo resolves each container path against all mounts of the service (including shadowing named volumes, `tmpfs`, and read-only binds) and keeps paths whose winning mount is a writable bind strictly inside `data_dir`.
- Update `holo docker config` and `holo docker up` to validate `holo.btrfs.nocow` syntax before modifying the host (failing on invalid entries without echoing raw values) and warn on paths that do not map to a writable bind mount under `data_dir`. `holo docker config` never creates directories or changes inode flags.
- Update `holo docker up` to prepare declared `holo.btrfs.nocow` directories under `data_dir` after bind-mount preparation, checking btrfs per target (via `fstatfs` on its deepest existing ancestor):
  - On non-btrfs targets, skip quietly without warnings or creating nested subdirectories.
  - On btrfs targets, create missing target directories (mode `0750`, symlink-safe below `data_dir`), set `FS_NOCOW_FL` (`+C`) on each target directory and any existing subdirectories inside it (never on parent directories above the target), warn rather than failing `up` on per-target filesystem preparation errors or unreadable foreign-owned folders, and warn without modifying files when existing regular files inside a target lack `+C`.
- Add a read-only, secret-free `btrfs_nocow` check to `holo system doctor` that inspects deployed `holo.managed=true` containers whenever `data_dir` is on btrfs or contains a btrfs mount (`skip`, `ok`, `warn`, or `fail` on probe timeout).
- Add `holo system btrfs nocow <service> [--dry-run] [--keep-old]` for explicit opt-in migration of existing Copy-on-Write database directories: uses a read-only helper scan during pre-flight and `--dry-run` (so foreign-UID folders are checked accurately), verifies uncompressed free space summed per filesystem, refuses targets containing immutable/append-only files or leftover staging folders, stops affected containers (including ancestor binds and `container:` network dependents) with the recovery journal, copies into a fresh `+C` sibling directory without reflinks via `holo __helper`, verifies `+C` and sizes, atomically swaps with `RENAME_EXCHANGE`, stores old copies inside a private `0700` `<data_dir>/.<app>.nocow-old-<time>/` folder (one numbered entry per target), restarts containers, and removes the old copies only after every stopped container restarts cleanly unless `--keep-old` is passed.
- Update `holo restore` to resolve declared `holo.btrfs.nocow` directories after restored config and stacks are applied and lazily mark matching extracted directories with `+C` on btrfs when entries at or beneath them are unpacked (never creating stray directories or breaking archived symlinks/files).
- Update `holo docker templates check` to reject invalid `holo.btrfs.nocow` syntax or paths that do not map to a writable bind mount under `${HOLO_DATA_DIR}/`, supporting both map and list labels and all mount forms.
- Update `holo tui` to route `system btrfs nocow` to the terminal and require confirmation unless `--dry-run` is set.
- Update user documentation (`docs/`), `holo agent` topics, and `AGENTS.md` to document `holo.btrfs.nocow`, `holo system btrfs nocow`, and the btrfs trade-offs (no btrfs compression, no per-block data checksums or multi-device self-healing inside marked folders, higher uncompressed disk usage, and one-time Copy-on-Write for blocks modified while a btrfs snapshot exists, including `holo backup` in snapshot mode).

### Commands, Options, Preferences, and Generated Files

- **Added command:** `holo system btrfs nocow <service> [--dry-run] [--keep-old]` (plus internal hidden helper subcommands `holo __helper nocow-scan` and `holo __helper nocow-migrate`).
- **Changed commands:** `holo docker config`, `holo docker up`, `holo system doctor`, `holo restore`, `holo docker templates check`, `holo tui`.
- **Preferences (`holo config` keys and `HOLO_*` variables):** None added, changed, or removed.
- **Generated files:** None added, changed, or removed.

## Compatibility

Existing stacks without `holo.btrfs.nocow` deploy identically on both btrfs and non-btrfs hosts. Stacks with valid mapped `holo.btrfs.nocow` paths on non-btrfs targets also deploy identically with no extra directories or warnings. No migration note in `docs/upgrade-notes.md` is needed.

## Non-Goals

- Never automatically rewrite, copy, or convert existing Copy-on-Write files during `holo docker up`, `holo update`, or `holo system doctor`.
- Do not add new `holo config` preferences or hard-code application paths (such as Plex's database path) in holo itself; application paths belong in service Compose files or community templates (`l3uddz/holo-templates`).
- Do not change btrfs mount options, run btrfs defragmentation or balance, or require external `chattr`/`lsattr` binaries.
- Do not implement the `l3uddz/holo-templates` (`plex`) template PR in this repository; that follows in `l3uddz/holo-templates` once the `holo` release containing this change is published.

## Capabilities

### New Capabilities

- `btrfs-nocow`: Declarative `holo.btrfs.nocow` label contract and `holo system btrfs nocow <service>` safe opt-in migration for btrfs `nodatacow` directories.

### Modified Capabilities

- `stack-deployment`: Validate `holo.btrfs.nocow` during `holo docker config` and `up`, and prepare btrfs `nodatacow` directories with non-`+C` warnings during `holo docker up`.
- `system-doctor`: Add the read-only, secret-free `btrfs_nocow` diagnostic check row.
- `restore`: Lazily apply `+C` to declared `holo.btrfs.nocow` directories on btrfs as matching entries are unpacked, and report `.nocow-old-*` leftovers.
- `community-templates`: Validate `holo.btrfs.nocow` syntax and writable bind-mount mapping in `holo docker templates check`.
- `terminal-ui`: Route `system btrfs nocow` to the terminal and require confirmation unless `--dry-run` is set.

## Impact

- **Crates:** `holo-sys`, `holo-docker-core`, `holo-docker`, `holo-templates`, `holo-backup`, `holo-system`, `holo-tui`, `holo-agent`, and `holo` integration tests (including real-btrfs tests in `test:docker`).
- **Dependencies:** No new external crates; uses safe Linux `statfs` and `FS_IOC_GETFLAGS`/`FS_IOC_SETFLAGS` ioctls already provided by `rustix`.
- **Follow-up outside this repo:** Add the `db_nocow` question to `plex` in `l3uddz/holo-templates` after releasing `holo` (choosing either `default = false` to preserve `CONTRIBUTING.md`'s existing-service default rule, or explicitly amending `CONTRIBUTING.md` and release notes if opting for `default = true`).
