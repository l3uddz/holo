# Design

## Context

See `proposal.md` for motivation and scope.

Constraints in the current codebase that shape this design:

- `unsafe_code = "forbid"` across the workspace (`Cargo.toml`); clippy enforces cognitive complexity below 10 and denies `unwrap`, `expect`, and `panic` outside tests.
- `rustix 1.1.6` (already a workspace dependency with `fs` enabled) exposes safe `rustix::fs::{statfs, fstatfs, IFlags, ioctl_getflags, ioctl_setflags}` on all Linux targets (`gnu` and `musl`, via `linux_raw_dep`, with no crate enabling `use-libc`).
- `holo docker up` runs as an unprivileged host user and prepares bind-mount sources under `data_dir` in `holo-docker/src/mounts.rs` with mode `0o750`, without `chown`.
- `holo system doctor` is strictly read-only (writes no files) and never forwards `holo env` secrets to diagnostic subprocesses. `check_docker()` currently returns `docker_present = true` even when the daemon is unreachable or times out, so `btrfs_nocow` must gate on `Status::Ok` (`docker_reachable`).
- `holo-backup` currently depends on `holo-system` solely for `holo_system::mountinfo` (pure `std` parsing of `/proc/self/mountinfo`), while `holo-backup` owns the privileged static-binary helper (`holo __helper` / `holo-helper:empty`) and the container stop/start recovery journal (`backup-stopped`).
- `mise run test` runs on GitHub Actions `ubuntu-latest` (ext4/tmpfs) without root or btrfs, while `.github/workflows/docker.yml` (`mise run test:docker`) runs on `ubuntu-latest` with `sudo` and a real Docker daemon.

## Goals / Non-Goals

**Goals:**

- Reuse `rustix` for zero-`unsafe`, zero-subprocess `fstatfs` and `FS_NOCOW_FL` (`+C`) operations on Linux.
- Share one label parser and mount-aware container-to-host path resolver across `holo-docker`, `holo-system`, `holo-backup`, and `holo-templates`.
- Encapsulate migration orchestration (locks, stop journal, container stops, helper scan/migrate/cleanup, progress) behind one clean entry point in `holo-backup` called by `holo-system`.
- Keep `holo docker up` and `holo system doctor` fast and native (no helper container, no `sudo`, no extra files written on `doctor` or `config`).
- Verify real Linux kernel btrfs ioctls, `+C` inheritance, helper seccomp compatibility, and `RENAME_EXCHANGE` on a real loop-mounted btrfs filesystem in `mise run test:docker`.

**Non-Goals:**

- Supporting non-Linux filesystems or non-btrfs `nodatacow` flags (clean no-op wherever `f_type != BTRFS_SUPER_MAGIC`).
- Rewriting live database files while containers run.
- Adding a new workspace crate (every responsibility fits existing crates).

## Crate and Module Ownership

New crate dependency edges:
- `holo-backup` drops its dependency on `holo-system` (using `holo-sys::mountinfo` instead).
- `holo-system` adds dependencies on `holo-sys`, `holo-docker-core`, and `holo-backup`.

Module breakdown:

1. **`holo-sys`**:
   - `crates/holo-sys/src/mountinfo.rs` (moved from `holo-system` and used directly by `holo-system` and `holo-backup`): pure `/proc/self/mountinfo` reader and parser (`HOLO_TEST_MOUNTINFO` in debug builds).
   - `crates/holo-sys/src/btrfs.rs` (new):
     - `BTRFS_SUPER_MAGIC` (`0x9123_683e`), shared with `holo-backup/src/snapshot.rs`.
     - `is_btrfs_fd(fd)` via `rustix::fs::fstatfs` (checked per target on the deepest existing ancestor opened with `O_NOFOLLOW` below the canonical bind source, never relying solely on `data_dir`'s filesystem).
     - `has_nocow(fd)` (`ioctl_getflags`) and `set_nocow(fd)`: checks `old_flags = ioctl_getflags(fd)`; if `NOCOW` is already set returns `Ok(false)`. Because Linux `fs/btrfs/ioctl.c` (`check_fsflags`) rejects `(flags & FS_NOCOW_FL) && (old_flags & (FS_COMPR_FL | FS_NOCOMP_FL))` with `EINVAL` in a single call, when `old_flags` contains `IFlags::COMPRESSED` or `FS_NOCOMP_FL` (`IFlags::from_bits_retain(0x400)`), `set_nocow` clears those two bits in a first `ioctl_setflags`, then sets `IFlags::NOCOW` in a second `ioctl_setflags`.
     - Symlink-safe component traversal below a canonical bind source (`O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`; never `openat2` to stay safe under Docker's default seccomp profile) for creating missing nested directories (mode `0o750`, owned by the invoking user, inheriting setgid), flagging target and existing subdirs on the same `dev`, and bounded recursive scanning of regular files (cap: 10,000 entries for `up`/`doctor`, unbounded for helper scan/migration), returning distinct outcomes: all `+C`, confirmed non-`+C` files (count + apparent bytes), unreadable (`EACCES`/`EPERM` — reported as "not checked", never as missing `+C`), or scan cap reached.
     - Immutable/append-only detection (`IFlags::IMMUTABLE | IFlags::APPEND`) during pre-flight scan so migration refuses files that would block old-copy deletion.
     - Debug-only test hook (`HOLO_TEST_BTRFS_NOCOW`) storing simulated per-inode flags for unit and CLI control-flow tests on ext4/tmpfs.
2. **`holo-docker-core`**:
   - `crates/holo-docker-core/src/nocow.rs` (new):
     - `LABEL = "holo.btrfs.nocow"`.
     - Label parser/validator accepting map or list labels (`- KEY=VALUE`), ignoring whitespace-only lines, treating `""` / `"none"` as disabled, normalizing consecutive `/` and `.` and trailing `/` (keeping internal spaces intact), rejecting relative paths, `/`, `..`, and NUL with an error naming only service and line number (never echoing the raw value).
     - **Three explicit input adapters:**
       1. Resolved Compose JSON (`docker compose config --format json`) — applies `compose::unescape` to label and mount strings.
       2. Uninterpolated template Compose JSON (`docker compose config --no-interpolate --no-path-resolution --format json` in `template_check.rs`) — handles map/list labels, object/string `volumes`, and `tmpfs` strings without expanding variables.
       3. `docker inspect` JSON (`holo system doctor`) — reads `{{json ...}}` rows directly **without** `compose::unescape` (Docker stores already-unescaped runtime strings).
     - Mount-shadowing resolver: selects the longest component-wise `target` prefix across **all** mounts of the service (writable binds, read-only binds, named volumes, and `tmpfs` entries with `:options` stripped). Keeps a path only when the winning mount is a writable bind whose canonicalized `source` (`existing_prefix_or_dangling`) places the resolved path strictly inside canonical `data_dir` with no `..` components, pruning redundant nested descendants and deduplicating across services.
   - `crates/holo-docker-core/src/view.rs`: project declared `holo.btrfs.nocow` paths and mount specs (including `tmpfs` and read-only binds) onto `ComposeService` so `holo restore` reuses the exact same resolver.
3. **`holo-backup`**:
   - `crates/holo-backup/src/stops.rs`: add `Containers::for_nocow(targets, data)`:
     - Selects every running container with any bind mount (writable **or** read-only) whose canonical `source` lies strictly inside `data_dir` and overlaps any target (`source.starts_with(target) || target.starts_with(source)`), plus `container:` network dependents, ignoring `holo.backup.stop: "false"`.
     - Refuses `--rm` containers, paused containers, and any running container with a **writable** bind of `data_dir` or an ancestor (`data.starts_with(source)`); warns on read-only broad binds.
     - Generalize the recovery journal note only if existing tests allow (keep `"recovering containers for {} from an interrupted backup or restore"` or extend without breaking existing assertions).
   - `crates/holo-backup/src/nocow/` (`mod.rs`, `scan.rs`, `migrate.rs`) + `crates/holo-backup/src/helper.rs` + `crates/holo-backup/src/lib.rs`:
     - Add three hidden helper subcommands:
       - `HelperCommand::NocowScan { bind_source, path }` (mounted read-only with `DAC_READ_SEARCH` only): used during pre-flight and `--dry-run` so foreign-owned `0700` directories (e.g., Postgres UID `999`) are accurately checked for btrfs, non-subvolume, nested mounts/subvolumes, immutable/append-only files, special files, leftover `.nocow-stage-*` siblings, already-`+C` status, and deduplicated uncompressed byte totals.
       - `HelperCommand::NocowCopy { bind_source, live, stage }` (mounted read-write on `data_dir` with `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `SETFCAP`): after containers stop, re-validates `live` on `O_NOFOLLOW` descriptors (real dir, on btrfs, not symlink/mount/subvolume, no nested mounts/subvolumes, no immutable/append-only or special files, no leftover staging), creates `stage` (`0o700`, clears inherited ACLs, sets `+C`), copies `live` → `stage` using `helper::copy_blocks` (explicit 128 KiB `read`/`write`, never `std::io::copy` or `std::fs::copy` which may call `copy_file_range`), preserves in-target hard links (hard links pointing outside `live` are copied independently), symlinks, owners, modes, non-restricted xattrs/ACLs (same policy as `extract.rs`, additionally skipping `btrfs.*` xattrs such as `btrfs.compression` because the kernel rejects setting compression properties on `+C` inodes with `EINVAL`), and timestamps (directory metadata applied bottom-up), verifies every copied directory and regular file has `+C` with matching counts and sizes, `fsync`s files and directories, and reports copy progress via `holo_log::Progress`. Any failure or interrupt in this phase is guaranteed pre-swap so `helper.remove_cleanup` safely deletes `stage`.
       - `HelperCommand::NocowSwap { bind_source, live, stage, old_slot, time }` (mounted read-write on `data_dir` with `DAC_OVERRIDE`, `FOWNER`): atomically exchanges verified `stage` ↔ `live` via `renameat_with(..., RenameFlags::EXCHANGE)`, syncs the parent, and moves the swapped-out old directory into `old_slot` (`RenameFlags::NOREPLACE`, falling back to a `0o700` sibling wrapper `<parent>/.<basename>.nocow-old-<time>/data` on `EXDEV` and removing `old_root` if empty, noting it sits inside the app tree if retained). Any failure or interrupt in this phase NEVER auto-deletes `stage`.
     - Expose one clean orchestration entry point `holo_backup::run_nocow(config, request)` that acquires `BackupLock` and `StackLock`, recovers `backup-stopped`, reuses `protect_config` / `protect_stacks` / `backup_dir` overlap guards, sums required uncompressed free space per filesystem (grouping by mount source / device) across all targets needing migration, runs dry-run preview or stop → per-target migrate (into one shared `0o700` `<data_dir>/.<app>.nocow-old-<time>/` folder with numbered subfolders `0-<name>`, `1-<name>`, …) → restart → conditional cleanup, and handles partial multi-target failure explicitly (keeping swapped targets swapped, restarting containers, retaining the `0o700` old-copy folder, and naming succeeded/failed targets and the old-copy path).
   - `crates/holo-backup/src/restore.rs` & `crates/holo-backup/src/extract.rs`:
     - Sequence label resolution **after** `staged.apply(interrupt)` in `restore()`, reloading `Config::load()` when config was restored (else current `Config`) with `plan.data` as `data_dir`.
     - Pass repeatable `--nocow-dir <rel>` to `HelperCommand::Extract`. Inside `extract::unpack_members`, do **not** pre-create directories upfront; instead, when unpacking a directory entry at or beneath a declared `nocow` path—or creating missing parent directories for a child entry beneath one—set `+C` on that directory (if on btrfs) before creating any children inside it, and skip `btrfs.*` xattrs on entries at or beneath marked `nocow` paths (preventing `EINVAL` when restoring archives taken from `+c` compressed trees). Archived symlinks/files at a declared path unpack as-is, and absent paths create nothing.
     - Extend `restore::leftovers` to note `.<name>.nocow-old-*` directories at the top of `data_dir`.
4. **`holo-system`**:
   - `crates/holo-system/src/btrfs_nocow.rs` (new) + `crates/holo-system/src/lib.rs`: add `holo system btrfs nocow <service> [--dry-run] [--keep-old]` (clap field `dry_run` so `holo-tui`'s `DRY_RUN_COMMANDS` matches) delegating to `holo_backup::run_nocow`.
   - `crates/holo-system/src/doctor.rs`: add `check_btrfs_nocow(config, docker_reachable)` between `btrfs` and `stacks`:
     - Skips if `!docker_reachable` (i.e. `check_docker()` did not return `Status::Ok`) or if `mountinfo` shows no btrfs mount containing or beneath `data_dir`.
     - Queries `docker ps -a -q --filter label=holo.managed=true` and `docker inspect --format '{{json .Name}} {{json .Mounts}} {{json .HostConfig.Tmpfs}} {{json (index .Config.Labels "holo.btrfs.nocow")}}'` using the 10-second `run_probe` timeout (`fail` on timeout, `warn` on ordinary Docker inspect error).
     - Checks each resolved target via `fstatfs` (including `.HostConfig.Tmpfs` entries in shadowing resolution), reports `skip` if no container declares a btrfs target and no leftover `.nocow-old-*` exists, `ok` when all btrfs targets and files have `+C` with no leftovers, and `warn` distinguishing confirmed non-`+C` files, unreadable folders ("not checked"), capped scans, and leftover `.nocow-stage-*` / `.nocow-old-*` folders.
5. **`holo-docker`**:
   - `crates/holo-docker/src/deploy/prepare.rs` and `crates/holo-docker/src/deploy/mod.rs`:
     - Validate `holo.btrfs.nocow` syntax and warn on unmapped/shadowed paths in `validate` (`config`) and in `prepare_host` (`up`) **before** `bind_mounts(&config)`.
     - After `bind_mounts(&config)` on `up`, prepare resolved targets per target via `fstatfs`: skip non-btrfs silently, create missing btrfs targets (`0o750`, symlink-safe), set `+C` (two-ioctl safe), warn (never abort `up`) on per-target filesystem errors (`EACCES`, `EPERM`, `EROFS`, `EINVAL`, symlinks), and warn clearly on confirmed non-`+C` files versus unreadable/capped folders.
6. **`holo-templates`**:
   - `crates/holo-templates/src/template_check.rs`: validate `holo.btrfs.nocow` using the uninterpolated template adapter (map or list labels; all `volumes` and `tmpfs` entries; literal paths without `$` must win a writable bind under `${HOLO_DATA_DIR}/`).
7. **`holo-tui`, `holo-agent`, and `docs/`**:
   - `crates/holo-tui/src/action.rs`: add `"system btrfs nocow"` to `TERMINAL_COMMANDS` and `DRY_RUN_COMMANDS` in the same commit that adds the CLI subcommand so `palette_covers_the_cli` stays green on every commit.
   - Update `docs/{deploy,host-setup,services,templates,backup,tui,getting-started}.md`, `crates/holo-agent/topics/{overview,services,backup}.md`, and `AGENTS.md`.

## Decisions

### 1. Container-path mapping across all mounts instead of app-root gitignore paths
- **Decision:** Interpret `holo.btrfs.nocow` entries as container paths and resolve them against **all** mounts (`volumes` binds, named volumes, read-only binds, and `tmpfs`) using longest `target` prefix match; accept only when the winner is a writable bind strictly inside canonical `data_dir`.
- **Rationale:** Templates know container paths even when host subfolder names differ, and matching across all mounts prevents flagging a shadowed host path that the container never writes to.
- **Alternative considered:** Matching only writable binds or using app-root gitignore paths like `holo.backup.exclude`. Rejected because matching only writable binds misses shadowing `tmpfs`/named-volume/read-only mounts, and app-root paths break when host subfolder names differ from container mount targets.

### 2. Native `rustix` ioctls (two-ioctl `COMPR`/`NOCOMP` clearing) instead of `chattr`/`lsattr`
- **Decision:** Use `rustix::fs::{fstatfs, ioctl_getflags, ioctl_setflags, IFlags::NOCOW}` directly, clearing `FS_COMPR_FL | FS_NOCOMP_FL` (`0x008 | 0x400`) in a prior ioctl when present before setting `FS_NOCOW_FL`.
- **Rationale:** Zero external binary dependency, zero `unsafe` in holo, works inside `holo-helper:empty`, avoids TOCTOU by acting on `O_NOFOLLOW` fds, and avoids the btrfs kernel `check_fsflags` `EINVAL` when a directory already carries `+c` or `+m`.
- **Alternative considered:** Shelling out to `chattr`/`lsattr` or clearing `COMPRESSED` in the same ioctl. Rejected because external binaries aren't in `holo-helper:empty` and a single ioctl fails with `EINVAL` on btrfs.

### 3. Helper container for `holo system btrfs nocow` (scan + migrate), native syscalls for `up` and `doctor`
- **Decision:** `up` and `doctor` run natively (reporting foreign-owned `0700` folders as "not checked"); `holo system btrfs nocow` uses read-only `nocow-scan` (`DAC_READ_SEARCH`) for pre-flight/`--dry-run` and `nocow-migrate` (`CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `SETFCAP`) for copy/verify/exchange, orchestrated through one `holo_backup::run_nocow` entry point.
- **Rationale:** Keeps `up` and `doctor` fast with zero extra container overhead, while making `--dry-run` and migration work identically on both user-owned (Plex) and foreign-UID-owned (Postgres UID `999`) directories without `sudo` or duplicated lock/stop/helper logic.

### 4. Private `0700` per-run old-copy folder outside the app tree, deleted after clean restart
- **Decision:** Store swapped old copies as numbered subfolders inside one mode `0o700` `<data_dir>/.<app>.nocow-old-<time>/` folder (falling back to a `0o700` sibling wrapper on `EXDEV`, warning that the fallback sits inside the app tree if kept), deleting it only after every stopped container restarts cleanly unless `--keep-old` is set. Document that removing a root-owned `--keep-old` folder created by the helper requires `sudo` (matching `holo restore`'s `.replaced-*` folders).
- **Rationale:** Preserves parent-directory access restrictions (a `0755` inner folder never becomes readable under `/opt`), avoids filename collisions across multiple targets in one service, and keeps multi-gigabyte old copies out of `holo backup` even with `--keep-old` or a restart failure.

### 5. `holo system doctor` inspects deployed managed containers via JSON format
- **Decision:** `btrfs_nocow` runs when Docker is reachable (`Status::Ok`) and `mountinfo` shows btrfs on or beneath `data_dir`, querying `docker ps -a` and `docker inspect --format '{{json ...}}'` without `compose::unescape`.
- **Rationale:** Strictly honors `system-doctor`'s read-only and zero-secret rules, handles multiline labels safely via JSON, and avoids double-unescaping literal `$$`.

### 6. Lazy `+C` marking during `holo restore` extraction, sequenced after config restore
- **Decision:** Resolve `holo.btrfs.nocow` after `staged.apply` using the reloaded restored `Config` and `plan.data`, then lazily apply `+C` inside `extract` only when unpacking directory entries (or creating parent dirs for child entries) at or beneath a declared path.
- **Rationale:** Works for backups taken on ext4 or older `holo` versions (which carry no `+C` flags), avoids breaking archives that have a symlink/file at the declared path, and never leaves stray root-owned directories when an archive predates the label.

### 7. Complexity and Secret Hygiene
- Keep every production function below cognitive complexity 10 by separating parsing, mount resolution, symlink-safe traversal, CoW scanning, copy/verify, and CLI formatting into small helpers. All library functions return `anyhow::Result` with context and never panic.
- **Secrets:** Invalid `holo.btrfs.nocow` syntax errors report only service name and line number, never the raw value. Unmapped-path warnings mask stored `holo env` values via `config.mask_stored_values`. `holo system doctor` never passes `holo env` secrets and never reads `.Config.Env`. `holo __helper` receives only host paths.

## Risks / Trade-offs

- **Disk space & no btrfs compression/data-checksums** → `+C` disables btrfs compression, per-block data checksums, and multi-device self-healing for marked directories. Mitigated by per-filesystem summed uncompressed free-space checks in `holo system btrfs nocow` and explicit trade-off documentation (noting btrfs metadata checksums remain enabled and `holo backup` still compresses and SHA-256-verifies archives).
- **`holo backup` snapshot-mode interaction** → Temporary read-only btrfs snapshots taken by `holo backup create` cause one-time CoW for blocks written *while the snapshot exists*; once deleted, unshared extents resume in-place `nodatacow`. Documented accurately in `docs/backup.md`, `docs/host-setup.md`, and template comments.
- **SIGKILL / power loss during migration** → A leftover `.<name>.nocow-stage-*` sibling may hold an unfinished copy or (if killed right after `RENAME_EXCHANGE`) the previous live data. Mitigated by never auto-deleting staging leftovers, refusing subsequent migrations while one exists with an explicit explanation, and warning in `holo system doctor`.
- **Concurrent deploy of another stack during migration** → Holding only the target service's stack lock does not prevent another stack's `up` from recreating a container that binds the app folder (same known limitation as `holo restore`). Mitigated by acquiring `BackupLock` and documenting not to deploy overlapping stacks concurrently.
- **Real btrfs testing vs ext4 CI** → `HOLO_TEST_BTRFS_NOCOW` tests control flow in `mise run test` on ext4/tmpfs, while `.github/workflows/docker.yml` (`mise run test:docker`) mounts a temporary loop-backed btrfs image (`HOLO_TEST_REAL_BTRFS_DIR`) to prove real kernel two-ioctl `FS_IOC_SETFLAGS`, `+C` inheritance on fresh deploys and `holo restore`, helper seccomp compatibility, reflink-free copy, and `RENAME_EXCHANGE`.

## Follow-Up Outside This Repository (`l3uddz/holo-templates`)

After releasing the `holo` version containing this change:

1. In `l3uddz/holo-templates`, add `db_nocow` (`type = "yes-no"`) to `plex/template.toml` (taking combinations from 64 to 128, within the 256 limit) and conditionally emit `holo.btrfs.nocow` for `/config/Library/Application Support/Plex Media Server/Plug-in Support/Databases` in `plex/compose.yml` with comments documenting the btrfs trade-offs (compression, data checksums, multi-device self-healing, disk usage, and temporary snapshot CoW).
   - **Default decision for that PR:** `l3uddz/holo-templates`'s `CONTRIBUTING.md` currently states *"Give each new question a `default` that does not change what an existing service does."* Either use `default = false` to preserve that rule strictly, or—if the maintainer approves `default = true` for out-of-the-box btrfs protection—update `CONTRIBUTING.md` and call out the existing-service behavior change in the `holo-templates` release notes.
2. Raise `HOLO_VERSION` in `.github/workflows/ci.yml`, `.github/workflows/smoke.yml`, and `README.md`, run `holo docker templates check .`, verify a fresh Plex first start with a pre-created `Databases` directory on btrfs manually (since GitHub smoke runners use ext4), and tag a release of `l3uddz/holo-templates`.
