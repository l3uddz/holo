# Proposal

No GitHub issue is linked to this change.

## Why

Restoring a large app beside its live folder today requires enough free space in `data_dir` for a full second copy of the app, even when almost every file on disk matches the snapshot. On btrfs hosts where an app holds most of the filesystem, an atomic restore is blocked until the user moves or deletes live data first, and remote restores re-download unchanged files unnecessarily.

## What Changes

- On btrfs, when restoring an app that already has a live directory in `data_dir`, verify the snapshot contains the `/apps/<name>` root directory and seed `<data_dir>/.<name>.restore-<time>/apps/<name>` with btrfs reflinks (`FICLONE`) of snapshot-matching non-empty regular files from the live folder before running `restic restore --overwrite always` (without `--sparse` so a verification read error on a seeded file cannot leave stale bytes where the snapshot starts with zeros).
- Seed only paths that are non-empty regular files in both the snapshot and the live directory, skipping `holo.btrfs.nocow` (`+C`) directories and any live source file carrying `+C`, so live databases never take copy-on-write splits and type transitions (file to directory, directory to symlink, or file to socket) cannot fail.
- Always use this reflink-seeded path on eligible btrfs restores, even when `data_dir` has room for a full copy, so unchanged files are reused from disk instead of re-downloaded from remote storage.
- For single-app, apps-only restores on btrfs with an existing live folder where the full snapshot exceeds free space, defer space rejection until after seeding: run `restic restore --dry-run --overwrite always --json` inside the restore helper, measure free space and capacity after seeding, and require `estimated_bytes + min(1 GiB, capacity / 100) <= free` before restoring or stopping any container.
- Keep `holo restore --dry-run` helper-free: on an eligible single-app btrfs restore whose full snapshot exceeds free space, print the restore plan, warn that space will be confirmed after checking live file reuse before stopping containers, and exit with the plan's normal status (`0`, or `1` if another app failed in the run). Keep full restores, multi-app restores, missing live folders, and non-btrfs filesystems on the existing upfront space check (with an added btrfs single-app hint when an oversized live app blocks a multi-app or full restore).
- Surface seeding, space-checking/verifying, and restore progress cleanly without mixing meters or showing stalled `0 B · 0 B/s` output during seeding or hashing, and log reused and restored totals when live files are reused.
- Update `docs/backup.md`, `crates/holo-agent/topics/backup.md`, and `AGENTS.md` to explain btrfs reflink-seeded restores, sparse-file behavior on modified/new seeded files, shared-extent `.replaced-*` cleanup expectations, and the new module and debug test seams.

### Non-goals

- In-place destructive restores (`--in-place` or `restic restore --delete` directly onto the live app folder).
- Changing backup snapshot formats, Restic repository layout, or `holo backup` behavior.
- Adding new CLI flags, `holo config` preferences, or user-facing `HOLO_*` environment variables.
- Reflink seeding on non-btrfs filesystems (such as XFS or tmpfs), where reflink support cannot be confirmed without a write probe.
- Allowing partial multi-app or full restores to write configuration or swap earlier apps before a later app fails a space check.

### Commands, options, preferences, and generated files

- **Commands changed:** `holo restore` (and internal `holo __helper restic-restore`). No commands are added or removed.
- **Options:** None added, changed, or removed.
- **Preferences (`holo config` keys and user-facing `HOLO_*` variables):** None added, changed, or removed. Debug builds add one internal test seam, `HOLO_TEST_FS_CAPACITY` (paired with existing debug-only `HOLO_TEST_FREE_SPACE`), and a `fail_reflink` directive in `HOLO_TEST_BTRFS_NOCOW`.
- **Generated files:** None added, changed, or removed. Restores continue to use the temporary `<data_dir>/.<name>.restore-<time>` staging folder and `<data_dir>/.<name>.replaced-<time>` backup folder.

### Stack compatibility

Existing stacks deploy the exact same way after this change. No migration note is needed in `docs/upgrade-notes.md`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `restore`: Add snapshot-directed btrfs reflink seeding for app restores (omitting `--sparse` when seeded), single-app deferred low-space verification with a filesystem-scaled safety reserve, helper-free `--dry-run` warning behavior preserving normal exit status for eligible single-app btrfs restores, btrfs single-app recovery hints on multi-app/full shortfalls, and phase-separated seeding/verifying/restoring progress with reused-byte summary reporting.

## Impact

- `crates/holo-sys`: Add safe `btrfs::reflink_file` wrapping `rustix::fs::ioctl_ficlone`, with matching debug-only simulation and `fail_reflink` injection in `btrfs_fake.rs`. Zero `unsafe` code and no new dependencies.
- `crates/holo-backup`: Add `restore_seed.rs` for symlink-safe, mount-checked snapshot-directed reflink seeding; update `manifest.rs` (`filesystem_space` and `delta_space_reserve`), `restore.rs`, `helper.rs`, `restic_helper.rs`, and `restic.rs`.
- `crates/holo`: Add unit tests, fake-Docker integration tests in `tests/backup.rs`, and real-btrfs Docker contract tests in `tests/docker_real.rs`.
- `docs/backup.md`, `crates/holo-agent/topics/backup.md`, `AGENTS.md`: Document btrfs reflink restore behavior, sparse-file and shared-extent trade-offs, and module/test-seam layout.
