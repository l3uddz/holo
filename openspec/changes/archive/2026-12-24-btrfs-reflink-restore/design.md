# Design

## Context

See `proposal.md` for motivation and scope, and `specs/restore/spec.md` for observable requirements.

Today, `holo restore` stages each app snapshot into a fresh empty folder `<data_dir>/.<name>.restore-<time>/apps/<name>` inside the `--network none` helper container (`holo __helper restic-restore`), remaps owners while preserving `security.capability` and timestamps, stops bound containers, atomically exchanges `<wrap>/apps/<name>` with `<data_dir>/<name>` via `renameat2(RENAME_EXCHANGE)`, and moves the old folder to `.<name>.replaced-<time>`.

Several existing building blocks already make btrfs reflink seeding clean and safe:
- `helper.rs` (`restic_restore_command`) already bind-mounts `data_dir` read-write at its host path, so `<data_dir>/<name>` and `<data_dir>/.<name>.restore-<time>` sit on the same mount inside the helper container (avoiding pre-Linux-5.18 cross-mount `FICLONE` failures).
- `rustix 1.1.6` is already in `Cargo.toml` with the `fs` feature and provides safe `rustix::fs::ioctl_ficlone(&dst, &src)` with zero `unsafe`.
- `restic::Restic::ls_exact_app_nodes` already produces a lossless raw-byte list of every entry under `/apps/<name>` (falling back to `restic cat tree`/`blob` whenever a path contains `U+FFFD`), and both `restic ls --json` and `restic cat tree` expose each file node's `size` (omitted when zero in `cat tree`).
- `bridge::with_bridge` runs an accept loop handling multiple sequential Unix-socket connections, so running `restic restore --dry-run` followed by `restic restore` inside one helper container works over the same remote `rclone` bridge.
- `Paths::check` already refuses restoring onto a mount point, btrfs subvolume root, or folder containing a nested mount.

## Goals / Non-Goals

**Goals:**
- Reuse unchanged regular files on btrfs via `FICLONE` reflinks while preserving holo's atomic exchange, short container downtime window (exchange only), metadata/ACL/hardlink fidelity, missing-app-root safeguard, and zero-`unsafe` codebase.
- Avoid downloading unchanged files on remote btrfs restores even when `data_dir` has plenty of free space.
- Allow single-app, apps-only btrfs restores whose full snapshot exceeds free space to proceed when Restic's estimated restore size plus a safety reserve fits after seeding, while preserving "failed checks change nothing" for all restores.
- Keep `holo restore --dry-run` completely helper-free while preserving the plan's exit status when another app failed in the run.
- Exercise real kernel `FICLONE` inside `holo-helper:empty` on the CI 512 MiB loop-mounted btrfs image (`tests/docker_real.rs`), plus deterministic non-Docker unit and integration tests (`tests/backup.rs`).

**Non-Goals:**
- Destructive in-place restore (`restic restore --delete` onto `<data_dir>/<name>`). Verified against Restic 0.20.0: `--overwrite if-changed` misses same-size/same-mtime corruption, `--delete` destroys excluded files and nested mounts, interruption leaves a half-restored live folder, and downtime spans the entire download.
- Non-btrfs reflink probing (such as XFS) or new CLI options/config preferences.
- Changing `holo-log`'s `Progress` API or backup snapshot formats.

## Module Ownership

No new crate is added. Responsibilities stay in existing crates with small functions kept under clippy's cognitive complexity limit (< 10) and returning `anyhow::Result` with context (never panicking in non-test code):

- `crates/holo-sys/src/btrfs.rs` and `crates/holo-sys/src/btrfs_fake.rs`:
  - Add `pub fn reflink_file(src: BorrowedFd<'_>, dst: BorrowedFd<'_>) -> io::Result<()>`.
  - Release builds (and debug builds without `HOLO_TEST_BTRFS_NOCOW`) call `rustix::fs::ioctl_ficlone(dst, src)`.
  - Debug builds with `HOLO_TEST_BTRFS_NOCOW` simulate reflink by verifying both descriptors are on simulated btrfs, copying bytes from `src` to `dst`, and honoring an injectable `fail_reflink <dev>:<ino> <errno>` directive for error-handling tests.
- `crates/holo-backup/src/manifest.rs`:
  - Add `FilesystemSpace { free: u64, capacity: u64 }` and `filesystem_space(path: &Path) -> Result<FilesystemSpace>` backed by `rustix::fs::statvfs`, with `free_space(path)` delegating to it.
  - In debug builds when `HOLO_TEST_FREE_SPACE` is set, read `capacity` from optional `HOLO_TEST_FS_CAPACITY`, defaulting to `free` so small synthetic test values compute a proportional reserve.
  - Add pure `delta_space_reserve(capacity: u64) -> u64` returning `(capacity / 100).min(1024 * 1024 * 1024)`.
- `crates/holo-backup/src/restore_seed.rs` (new module):
  - Own snapshot-directed, symlink-safe, mount-checked btrfs reflink seeding (`seed_from_live`), NUL-delimited file-list writing/reading (`write_seed_file_list`), `nocow_dirs` component-prefix filtering on raw bytes, directory-chain descriptor caching, periodic seed progress callbacks, and errno classification.
- `crates/holo-backup/src/restore.rs`:
  - Detect btrfs eligibility (`is_btrfs_statfs(data)` and live directory exists), defer upfront space rejection only when `config.is_none() && apps.len() == 1 && on_btrfs && live_exists`, emit the `--dry-run` unconfirmed-space warning while returning `plan.status()`, and add the btrfs single-app hint to `SpaceShortfall` when an oversized live app blocks a multi-app or full restore (preserving the `restore config first with --config` prefix whenever `needs_config_first` is true).
  - During `Plan::build`, for every `seed_eligible` app, fetch `ls_exact_app_nodes`, verify the snapshot contains the `/apps/<name>` directory root (`raw_rel.is_empty() && kind == "dir"`), and cache those nodes on `AppRestore` so both `--dry-run` and multi-app/full restores fail before writing config or touching earlier apps, and execution makes no duplicate `ls` call. When `app.nodes` is absent during `restore_app` (new host with `declared_nocow`), fetch `ls_exact_app_nodes` and run the same root check. Derive both `verified_nocow_dirs` and the filtered non-empty snapshot regular-file list (`kind == "file" && size > 0`), write the list into a private `0700` host temp dir via `restic::runtime_temp_dir("holo-restore-seed-")`, and pass it to `helper.restic_restore`.
  - Format deferred space-shortfall errors in binary units with the recovery hint after cleaning up `<wrap_dir>`, and log `reused ... from live folder, restored ...` whenever `bytes_skipped > 0`.
- `crates/holo-backup/src/helper.rs`:
  - Extend `ResticRestoreRequest` with `seed_list_dir: Option<&Path>`, `live_dir: Option<&Path>`, and `check_delta_space: bool`.
  - Mount `seed_list_dir` read-only at `/var/tmp/holo-seed` (`CONTAINER_SEED_DIR`).
  - Stream structured `holo_event` lines and Restic JSON lines cleanly, switching `holo_log::Progress` instances between seeding, checking/verifying, and restoring phases and returning `ResticRestoreOutput` (reused/restored summary or structured `SpaceShortfall`).
- `crates/holo-backup/src/restic_helper.rs`:
  - Install `SIGINT`/`SIGTERM` handling immediately at the start of `run_restore` (before stdin read, seeding, dry-run, real restore, and owner remap) with a shared `interrupted` flag and `Mutex<Option<Pid>>` for the active `restic` child. After spawning `restic` and storing `Some(pid)` under the lock, immediately recheck `interrupted.load(Ordering::Acquire)` and forward `Signal::INT` if already set so no signal can slip between `spawn()` and registration.
  - Sequence: prepare `<wrap_dir>` (`0700`, clear inherited ACL) → pre-create verified `nocow_dirs` (`+C`) → seed from live (if enabled) → run `restic restore --dry-run --overwrite always --json` + `filesystem_space` reserve check (if `check_delta_space`) → run `restic restore` (`--overwrite always` without `--sparse` if seeded; `--sparse` if not seeded) → verify `<wrap>/apps/<app>` → `note_restored_nocow_children` → `remap_owners` (checking `interrupted` between entries).
- `crates/holo-backup/src/restic.rs`:
  - Preserve `#[serde(default)] pub size: u64` on `LsNode`, `RawTreeEntry`, and `RawLsNode` across both `ls` and `cat tree` paths.
  - Parse Restic restore `summary` JSON (`total_bytes`, `bytes_restored`, `bytes_skipped`, `files_restored`, `files_skipped`, all defaulting to `0` when omitted on valid `"message_type": "summary"` lines) and support phase-aware restore JSON streaming.

## Decisions

### 1. Snapshot-directed seeding via a mounted NUL-delimited file list and root-directory guard

**Decision:** During `Plan::build`, fetch `ls_exact_app_nodes` for each `seed_eligible` app, confirm it contains the root directory node (`raw_rel.is_empty() && kind == "dir"`), and cache the nodes on `AppRestore` for execution (applying the same root check if `ls_exact_app_nodes` runs later for `declared_nocow` without a live folder). Filter `ls_exact_app_nodes` to `kind == "file" && size > 0` (excluding `verified_nocow` subtrees) and write exact raw OS relative paths separated by `0x00` bytes into a private `0700` host temp file mounted read-only at `/var/tmp/holo-seed/files`. Inside `restore_seed.rs`, create `<wrap>/apps/<name>` and stage parent directories lazily only when an eligible live file is ready to clone (accepting directories already created by `prepare_nocow_dirs`).

**Why:**
- Prevents defeating the post-restore missing-app-root safeguard: if a rewritten snapshot keeps its tags and `original` ID but no longer contains `/apps/<name>`, host validation rejects it immediately and seeding never pre-creates an empty `<wrap>/apps/<name>` that could replace live data.
- Verified against Restic 0.20.0: blind seeding of the live tree fails on type transitions (live regular file where snapshot expects a directory breaks `--dry-run --delete` with `not a directory`; live non-empty directory where snapshot expects a symlink breaks real restore with `directory not empty`). Seeding only paths that are non-empty regular files in both trees eliminates both bugs, avoids cloning live data over a 0-byte snapshot file, avoids cloning excluded caches or stale files, and makes `--delete` unnecessary on a private staging folder.
- POSIX paths cannot contain `0x00`, so NUL delimiting preserves non-UTF-8 filenames losslessly at 1:1 byte size with O(1) memory in the helper (`BufReader::read_until(0, ...)`).

**Alternatives considered:**
- *Eagerly creating `<wrap>/apps/<name>` before seeding*: bypasses `extract::directory(&app_root)` if the snapshot omits `/apps/<name>`, risking live data loss with `--discard-old`.
- *Blind walk of live folder + `restic restore --delete`*: fails on type transitions and clones excluded/stale data.
- *Inline JSON array in `RestorePayload` over stdin*: high memory and serialization overhead (~4× for raw byte arrays) on apps with hundreds of thousands of files.

### 2. Always seed on eligible btrfs restores and omit `--sparse` when seeded

**Decision:** Whenever `data_dir` is on btrfs and `<data_dir>/<name>` is an existing real directory, always seed and run `restic restore --overwrite always` **without `--sparse`**. Run the extra `restic restore --dry-run --overwrite always --json` pass only when `check_delta_space` is true (`full_bytes > free` on a deferred single-app restore). Keep `--sparse` unchanged on non-seeded restores.

**Why:**
- Verified against Restic 0.18.0/0.20.0 source (`restorer.go` and `filerestorer.go`) and reproduced on Restic 0.20.0: with `--sparse --overwrite always`, if `verifyFile` fails with a read error (such as a btrfs data checksum `EIO` on a damaged live extent cloned by `FICLONE`), Restic leaves `file.state == nil`, opens the existing file without truncating it, keeps `file.sparse == true`, and `partialFile.WriteAt` skips leading zero bytes assuming a fresh hole — silently leaving corrupt live bytes in place and exiting `0`. Omitting `--sparse` when seeded forces Restic to write zeros explicitly and eliminates this silent corruption.
- Unchanged sparse files still preserve their exact btrfs holes via `FICLONE` because Restic skips them completely; modified files already lose sparseness under Restic (`file.state != nil` clears `sparse` and calls `fallocate`).
- Always seeding keeps one routinely exercised path on btrfs and saves remote bandwidth on unchanged files even when free space is ample.
- Verified against Restic 0.20.0: `--overwrite always` catches same-size/same-mtime corruption, truncates shrunken files, and restores permissions, timestamps, xattrs, ACLs, and hardlink pairs (`nlink=2`) even for skipped files.

**Alternatives considered:**
- *Keeping `--sparse` with `--overwrite always`*: causes silent corruption when `verifyFile` hits a read error on a seeded file whose snapshot copy begins with zeros.
- *Adding `--verify` alongside `--sparse`*: aborts the restore instead of repairing damaged live data.
- *Use `--overwrite if-changed`*: misses corruption when size and mtime match.

### 3. Skip both `verified_nocow` subtrees and any `+C` source inode

**Decision:** Skip seeding for (a) any snapshot path inside `verified_nocow` directories (component-aware raw-byte prefix match, including `.` for the whole app) and (b) any opened live regular file whose `holo_sys::btrfs::has_nocow(src_fd)` is true (or fails to query). Also skip 0-byte files on either side.

**Why:**
- Linux btrfs (`fs/btrfs/reflink.c`) allows `FICLONE` between two `+C` files (rejecting only mismatched `NODATASUM` with `EINVAL`). Reflinking a live `+C` database into the stage would share extents with the running container, forcing copy-on-write splits on live database writes while the stage exists.
- Checking `has_nocow(src_fd)` catches undeclared `+C` files, hardlink aliases, and runs where Compose views could not be read.

### 4. Descriptor-safe seeding, `statat`-first screening, directory-chain cache, and errno policy

**Decision:** In `restore_seed.rs`:
- Open `live_root` with `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` and `wrap_dir` with `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, verify `is_btrfs_fd(wrap_fd)` and `same_mount_fd(live_root, wrap_fd)`.
- Walk live directories component-by-component with `O_NOFOLLOW | O_DIRECTORY` and verify `same_mount_fd` on every directory and file descriptor.
- Before calling `openat` on the final live filename component, call `statat(parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)` and skip immediately unless `FileType::RegularFile` and `st_size > 0` (preventing `ENXIO` on Unix sockets or opening special devices). Then open with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC` and re-verify `fstat(&src_fd)` (`RegularFile`, `st_size > 0`) and `same_mount_fd` to close TOCTOU races.
- Maintain a small open directory-chain cache for consecutive sorted paths in the same parent directory so large trees avoid redundant path-prefix walks.
- Create `<wrap>/apps/<name>` and stage parent directories (`0o700`, `O_NOFOLLOW`, accepting `EEXIST` for directories already created by `prepare_nocow_dirs` and re-opening with `O_DIRECTORY | O_NOFOLLOW`) only after a live source file passes all checks, then create the destination file with `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC` (`0o600`) and call `holo_sys::btrfs::reflink_file`.
- **Errno policy:**
  - Any per-file error on live-side `statat`, `openat`, `fstat`, or `has_nocow` is treated as a per-file miss, except process resource exhaustion (`ENOMEM`, `EMFILE`, `ENFILE`).
  - On `reflink_file` error, immediately `unlinkat` the empty stage file (aborting if cleanup fails other than `ENOENT`). Treat destination-fatal and resource errors (`ENOSPC`, `EDQUOT`, `EROFS`, `ENOMEM`, `EMFILE`, `ENFILE`) as fatal (abort before stopping containers, clean up `<wrap_dir>`). Treat live-side and per-file clone errors — including `EIO`, `EUCLEAN`, `ENXIO`, `EWOULDBLOCK`/`EAGAIN`, `ENOENT`, `EINVAL`, `EXDEV`, `EOPNOTSUPP`/`ENOTSUP`, `EISDIR`, `ENOTDIR`, `ELOOP`, `ETXTBSY`, `EBADF`, `EPERM`, `EACCES` — as per-file misses so `restic restore` restores the file directly from backup (and surfaces any genuine destination `EIO` itself).

**Why:** Restoring over a damaged live inode (`EIO`/`EUCLEAN`) or a file-to-socket transition (`ENXIO`) is a core recovery scenario and must never block restoring from backup, while genuine destination space/read-only failures still fail fast before stopping containers.

### 5. Deferred low-space admission scope, reserve formula, and helper-free `--dry-run`

**Decision:**
- Defer upfront space rejection only when `plan.config.is_none() && plan.apps.len() == 1 && on_btrfs && live_exists`.
- Reserve formula: `min(1 GiB, capacity / 100)` using saturating arithmetic from `statvfs` measured **after** seeding. Require a clean `restic restore --dry-run --overwrite always --json` exit with a valid `"message_type": "summary"` line (treating omitted `total_bytes` as `0`) and `estimated_bytes.saturating_add(reserve) <= free`, where `estimated_bytes` is Restic's reported `total_bytes` (the logical size of changed and missing files to restore).
- Keep `holo restore --dry-run` helper-free: print the plan, warn that space is unconfirmed until live reuse is verified before stopping containers, and return `plan.status()` (`0`, or `1` if another app failed in the run, e.g. `holo restore latest --apps --dry-run` with one completed app and one failed app).

**Why:**
- Restricting deferred admission to single-app, apps-only restores guarantees that a space failure can never happen after config/stacks or an earlier app has already been written or swapped.
- `min(1 GiB, capacity / 100)` reserves 1 GiB on production volumes while scaling automatically to ~5 MiB on the 512 MiB CI btrfs loop image without extra configuration.
- Preserving `plan.status()` prevents a deferred dry-run warning from masking a failed app in the run.

### 6. Structured helper stdout protocol and phase-separated progress meters

**Decision:** Emit single-line JSON control records on helper stdout alongside Restic's `--json` lines using a `holo_event` key (never produced by Restic, which uses `message_type`):
- `{"holo_event":"phase","phase":"seed"|"check"|"restore"}`
- `{"holo_event":"seed_progress","seeded_bytes":u64,"seeded_files":u64}` (throttled to ~200 ms intervals during seeding plus a final update before leaving `seed`)
- `{"holo_event":"space_ok","estimated_bytes":u64,"reserve_bytes":u64,"free_bytes":u64}`
- `{"holo_event":"space_shortfall","estimated_bytes":u64,"reserve_bytes":u64,"free_bytes":u64}`

The host stdout reader (`helper.rs` + `restic.rs`) manages independent `holo_log::Progress` instances per phase so `Meter`'s 10-second sliding window never mixes phases or sees counts drop backwards:
- `seed` phase: tracks `seeded_bytes` against `Total::Unknown` from `seed_progress` events.
- `check` phase (`--dry-run --overwrite always --json`): tracks `bytes_skipped + bytes_restored` against `Total::Unknown`.
- `restore` phase (`--overwrite always --json` when seeded): while Restic is still verifying unchanged files (`bytes_restored == 0`), stay on `bytes_skipped` against `Total::Unknown` even after `total_bytes > 0` is reported for earlier changed/missing files, so ample-space restores do not stall at `0 B · 0 B/s`; the moment `bytes_restored > 0`, restart `Progress` cleanly on `bytes_restored` of `total_bytes` (the logical size of files being restored).
- On completion, when `bytes_skipped > 0`, logs `detail!("reused {} from live folder, restored {}", size(bytes_skipped), size(bytes_restored))` before `done!("restored ...")`. On non-seeded restores, `bytes_skipped` is `0` and progress behaves identically to today.

**Why:** Gives accurate, responsive progress across seeding, verification, and writing without changing `holo-log`, and avoids fragile stderr text parsing for space shortfalls.

### 7. Secrets handling

- `RESTIC_PASSWORD` continues to travel only over stdin in `RestorePayload` to `/tmp/pass` (`0600`) inside the `--network none` helper container.
- The mounted seed list holds only relative app file paths inside a private `0700` temp directory (`0600` file), cleaned up automatically via `TempDir` drop on host exit.
- All helper stderr diagnostics and returned errors pass through `restic::sanitize` and `holo_log::mask_text`, and stored `holo env` secrets remain masked in logs and errors.

## Risks / Trade-offs

- **[Logical-file space estimate]** Restic's `total_bytes` counts the full logical size of any modified or missing file (even if only a few bytes inside a large file changed), and does not model btrfs metadata overhead or concurrent writes by the running app before container stop → Mitigated by the `min(1 GiB, capacity / 100)` reserve, re-measuring `statvfs` after seeding, and cleaning up `<wrap_dir>` cleanly if `restic restore` still hits `ENOSPC` before exchange. A slightly modified huge file may still fail admission conservatively even if its physical delta would fit.
- **[Sparse files and compression on seeded restores]** Unchanged sparse files keep their exact btrfs holes (and compressed extents) via `FICLONE`, but newly written or modified files are written dense — and on a `compress=` btrfs mount, Restic's preallocation for multi-blob files may also leave newly written files uncompressed — because `--sparse` is omitted on seeded restores to prevent Restic's `verifyFile`-error silent-corruption bug → Documented in `specs/restore/spec.md` and `docs/backup.md`; space checks remain safe because Restic's `total_bytes` already counts logical sizes.
- **[Shared extents in `.replaced-<time>`]** Because unchanged files in `<live>` and `.<name>.replaced-<time>` share btrfs extents, deleting `.<name>.replaced-<time>` (or passing `--discard-old`) reclaims only extents that changed rather than the app's apparent size → Documented in `docs/backup.md`.
- **[Per-file verification cadence in Restic]** Restic updates `bytes_skipped` as each verified file completes, so hashing one very large unchanged file pauses the counter until that file finishes → Acceptable and clearly documented; multi-file trees advance smoothly, and phase switching keeps restore speed/ETA clean once writing begins.
- **[Extra hashing pass on low-space restores]** When `full_bytes > free`, Restic hashes seeded files once during `--dry-run` and verifies them during real `restore` → Only incurred when the full copy does not fit in free space, and still far faster than moving hundreds of GiB off-disk or re-downloading from remote storage.

## Migration Plan

No user migration, config change, or repository upgrade is required. Existing backups and stacks work unchanged; hosts on btrfs automatically gain reflink-seeded restores upon upgrading. Rolling back to an earlier release leaves no incompatible files on disk or in repositories.
