# Proposal

## Why

`holo backup` currently writes a full `.tar.zst` archive for every app on every run and uploads every byte to `backup_remote`. That wastes local staging disk space, burns daily upload quotas such as Google Drive's 750 GB limit, and multiplies remote storage by the retention count even when only a small fraction of app data changed. Replacing the tar archive engine with `restic` gives holo block-level deduplication, forever-incremental uploads, direct per-app and full-host restores from remote storage, and bounded growth via GFS retention and automatic pruning while keeping holo's Docker, btrfs snapshot, exclusion, and safe-restore workflows intact.

## What Changes

- **BREAKING: Replace tar+zstd backups and restores with `restic`**:
  - Remove holo's custom tar archive writer, tar extractor, tar manifest verifier, MD5/`rclone check` upload verifier, and `holo backup download`.
  - Store backups in encrypted Restic v2 repositories (requiring `restic >= 0.18.0` on `PATH` and `RESTIC_PASSWORD` in `holo env` or the environment), accessed through `rclone` for remote targets (`rclone:<backup_remote>/<host>/repo`) and at `<backup_dir>/repo` for local targets.
  - Keep one Restic repository per host, with one tagged snapshot per app per run of canonical path `/apps/<app>` (`kind:app`, `app:<encoded>`, `stack:<stack>`, `mode:<mode>`, `run:<time>`) and one final `kind:config` snapshot (committed with `restic backup .` from a private staging folder and promoted after exit 0) holding `manifest.toml` (format 2, redacting `data_dir`, rules/sources, and errors while keeping raw `skipped` paths inside the encrypted snapshot and masking them on `show`), `config/config.toml`, `config/env.toml`, and registered stacks, plus non-secret summary tags so listings and TUI refreshes need only one `--no-lock` snapshot query.
  - Run app backups inside `holo-helper` with `--network none`, pre-walking with holo's `.gitignore` matcher and `/proc/self/mountinfo` (preserving empty excluded directories, skipping mount points and device nodes, detecting nested btrfs subvolumes, and enforcing live-mode raced exclusions), dropping UID/GID to the host user with ambient `CAP_DAC_READ_SEARCH`, keeping `rclone` credentials and network access on the host via a Unix-socket `rclone serve restic --stdio` bridge, and passing `RESTIC_PASSWORD` and excludes over stdin (never in process arguments).
- **Direct-to-remote (`backup_keep_local = 0`) vs. local repo + `restic copy` (`backup_keep_local >= 1`)**:
  - When `backup_keep_local` is `0` and `backup_remote` is set, the active repository is `rclone:<backup_remote>/<host>/repo`: `create`, `ls`, `show`, `verify`, `prune`, `rm`, and `restore` target the remote repository directly (warning if a leftover `<backup_dir>/repo` exists from earlier use).
  - When `backup_keep_local >= 1`, back up into `<backup_dir>/repo` first, then copy missing runs in the remote retention window to `backup_remote` via `restic copy` (aligning chunker parameters with `--from-repo ... --copy-chunker-params`, resolving snapshots across repos by canonical ID `original.unwrap_or(id)` + tags, and copying `kind:config` last).
  - Replace `<config_dir>/backup-last-run.toml` with `<config_dir>/backup-state.toml` (with config-path collision guard) holding non-secret last-healthy-run app/stack presence for `backup_keep_local = 0` plus persisted `prune_pending` flags set before writes for crash-safe deferred pruning.
  - Simplify `backup_min_free` so local backups (`backup_keep_local >= 1`) check current free space in `backup_dir` directly, and skip local `backup_dir` checks when `backup_keep_local` is `0`.
- **Remote GFS retention (`daily`, `weekly`, `monthly`) alongside keep-last counts, plus crash-safe pruning**:
  - Add optional remote retention preferences `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly` (`0..=1000`, unset by default; local `<backup_dir>/repo` uses keep-last `backup_keep_local` only), and allow `backup_keep_remote` in `0..=1000` (default `14`) provided at least one remote retention count is at least `1`.
  - Compute expired runs in pure Rust (exact complement of the kept healthy union evaluated in configured `timezone` or UTC, failing closed if a configured timezone cannot be loaded, with retained failed/incomplete runs capped at the newest `2`), unpublish expired runs first by forgetting `kind:config` snapshots before forgetting `kind:app` snapshots, and run `restic prune --max-unused 5%` automatically whenever snapshots are forgotten or a persisted `prune_pending` flag marks an unfinished write.
  - Add `holo backup prune [--remote] [--max-unused <spec>] [--dry-run]` for manual space reclamation.
- **Direct remote inspect, verify, remove, and restore**:
  - Add `--remote`, `--host <host>`, and `--repo <path>` to `holo restore`, restoring full app snapshots into a private wrapper `<data_dir>/.<app>.restore-<time>` and exchanging `<wrap>/apps/<app>` to preserve root directory owner/mode/ACLs/xattrs, using `--no-lock --no-cache` for read-only local repos, `--exclude-xattr security.* --exclude-xattr !security.capability` (plus `--exclude-xattr btrfs.*` for btrfs apps with `holo.btrfs.nocow`), preserving `security.capability` and timestamps across UID/GID remapping, and stopping all read-write and read-only bound containers.
  - Add `--remote` (and `--host <host>` where read-only) to `holo backup show`, `holo backup verify`, and `holo backup rm`.
  - Update `holo backup verify` to take the backup lock and run `restic check` with optional `--read-data` or `--read-data-subset <spec>`.
- **Updated notifications, TUI, `system doctor`, CI workflow, agent topic, and docs**:
  - Update Pushover scheduled summaries to report newly added and total bytes, remote status (`direct`, `uploaded`, `upload failed`, `not set`), and removed runs.
  - Update `holo tui` Backups view to read local and remote Restic repositories via `--no-lock` summary tags, act directly on remote runs (`show`, `verify`, `rm`, `restore`), support `backup prune`, and drop `backup download`.
  - Add `restic` (`>= 0.18.0`) and `RESTIC_PASSWORD` checks to `holo system doctor`.
  - Provision static `restic` and `rclone` in `.github/workflows/docker.yml` and cover real Restic backup, copy, bridge, interruption, and btrfs `+C` restore in `crates/holo/tests/docker_real.rs`.
  - Remove unused `zstd` and `md-5` dependencies once migration completes.

### Scope and non-goals

- **GitHub issue**: None (no issue exists for this change).
- **Non-goals**:
  - Reading, verifying, uploading, or restoring legacy tar+zstd backup runs.
  - Supporting non-`rclone` remote URL schemes (such as native `s3:` or `sftp:` URLs in `backup_remote`); Google Drive, Cloudflare R2, S3, B2, SFTP, and SMB all go through `rclone`.
  - Running `restic mount` (FUSE) or exposing a web UI (users may point external tools such as Backrest at the same Restic repository independently).
  - Adding an interactive password prompt or automatic password generation during `holo backup create`; users set `RESTIC_PASSWORD` explicitly via `holo env set RESTIC_PASSWORD` (and keep an offline copy for disaster recovery).
- **Commands, options, preferences, and files**:
  - **Commands added**: `holo backup prune [--remote] [--max-unused <spec>] [--dry-run]`.
  - **Commands removed**: **BREAKING** `holo backup download`.
  - **Commands changed**:
    - `holo backup create`: uses Restic; streams directly to remote when `backup_keep_local == 0`.
    - `holo backup ls`: reads Restic snapshots with `--no-lock` (`--remote`, `--host`, `--all`, `--json`).
    - `holo backup show`: adds `--remote` and `--host <host>`, reads `manifest.toml` from `kind:config` with `--no-lock` (drops arbitrary folder path argument).
    - `holo backup verify`: **BREAKING** takes the backup lock and runs `restic check` with `[--remote] [--host <host>] [--read-data | --read-data-subset <spec>]`.
    - `holo backup upload`: copies missing runs from local repo to remote repo via `restic copy`, then forgets and prunes.
    - `holo backup rm <run>`: **BREAKING** unpublishes and forgets `<run>`'s snapshots from the local repo (or remote repo with `--remote`) and prunes.
    - `holo restore <run> [ADDRESS…]`: adds `--remote`, `--host <host>`, and `--repo <path>`, restoring from Restic snapshots.
  - **Preferences added**:
    - `backup_keep_daily` (`HOLO_BACKUP_KEEP_DAILY`, `0..=1000`, unset by default).
    - `backup_keep_weekly` (`HOLO_BACKUP_KEEP_WEEKLY`, `0..=1000`, unset by default).
    - `backup_keep_monthly` (`HOLO_BACKUP_KEEP_MONTHLY`, `0..=1000`, unset by default).
  - **Preferences changed**:
    - `backup_keep_remote` (`HOLO_BACKUP_KEEP_REMOTE`) accepts `0..=1000` (default remains `14`), warning when all four remote retention counts evaluate to `0`.
    - `backup_dir` (`HOLO_BACKUP_DIR`) stores the local Restic repository at `<backup_dir>/repo` when `backup_keep_local >= 1`.
  - **Stored secret variable**: `RESTIC_PASSWORD` (read from `holo env` or process environment).
  - **State files**: `<config_dir>/backup-state.toml` (mode `0600`) replaces `<config_dir>/backup-last-run.toml`. Restic's cache and pack temp directory live under `$XDG_CACHE_HOME/holo/restic` and `$XDG_CACHE_HOME/holo/restic-tmp` (respecting `RESTIC_CACHE_DIR`).
  - **Generated Compose files**: none changed.
- **Compatibility and migration**:
  - Existing stacks in the flat layout (`<stack>/<service>/compose.yml`) deploy identically (`holo docker`, `holo stack`, `.compose.auto*.yml`, and `HOLO_*` exports for existing keys stay compatible).
  - **BREAKING** for existing backup runs: legacy tar folders in `backup_dir` and on `backup_remote` are ignored and left untouched. `docs/upgrade-notes.md` will document installing static `restic >= 0.18.0`, setting `RESTIC_PASSWORD`, running a fresh `holo backup create`, extracting any old `.tar.zst` archive manually with `zstd -d | tar -x` if needed, and removing legacy tar folders once verified.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: Add `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly`, allow `backup_keep_remote` to be `0` when a GFS key is non-zero (warning when all remote retention counts are `0`), and update `backup_dir` for `<backup_dir>/repo`.
- `backup`: Replace tar+zstd archiving with Restic repositories (`>= 0.18.0`), define canonical `/apps/<app>` tagging and atomic `kind:config` commits with summary tags, preserve `.gitignore` exclusions via pre-walked exact exclude lists, add `RESTIC_PASSWORD`, `<config_dir>/backup-state.toml`, updated `backup_min_free`, `ls`/`show`/`verify`/`rm`, and `holo backup prune`.
- `backup-remote`: Replace `rclone copy` and `holo backup download` with `rclone:<backup_remote>/<host>/repo`, direct-to-remote streaming for `backup_keep_local = 0`, `restic copy` with chunker alignment and `id`/`original` matching for `backup_keep_local >= 1`, GFS + keep-last retention, transactional unpublish-first expiry, and updated `rclone` requirements.
- `restore`: Restore config, stacks, and apps from Restic snapshots locally or directly from remote (`--remote`, `--host`, `--repo`) using full-snapshot wrapper extraction to preserve root metadata, `--no-lock --no-cache` for read-only local repos, `--exclude-xattr` filtering, capability-preserving UID/GID remapping, `Containers::for_restore`, `holo.btrfs.nocow` (`+C`) pre-creation, and `backup-state.toml` protection.
- `backup-schedule`: Update Pushover summary lines for Restic added/total bytes, `direct` vs `uploaded` remote status, and forgotten/pruned counts.
- `terminal-ui`: Update the Backups view, `--no-lock` summary-tag refreshes, direct remote actions, `backup prune` routing, and removal of `backup download`.
- `system-doctor`: Add the `restic` (`>= 0.18.0`) check and include `RESTIC_PASSWORD` in `credentials`.
- `agent-guide`: Update the `backup` topic for Restic, `RESTIC_PASSWORD`, GFS retention, `backup prune`, direct remote restore, and removal of `backup download`.

## Impact

- `Cargo.toml`: Add `thread` feature to `rustix`, add `jiff` (`default-features = false, features = ["std", "tz-system"]`), and remove unused `zstd` and `md-5` workspace dependencies after full migration.
- `crates/holo-config`: `key.rs`, `cli.rs`, `lib.rs`.
- `crates/holo-backup`: add `xattr.rs`, `restic.rs`, `repo.rs`, `bridge.rs`, `config_snapshot.rs`, `restore_post.rs`, `run/state.rs`; refactor `helper.rs`, `signals.rs`, `manifest.rs`, `run/`, `remote.rs`, `rclone.rs`, `retention.rs`, `restore.rs`, `extract.rs`, `inspect.rs`, `overview.rs`, `notify.rs`, `nocow/migrate.rs`, and `lib.rs`; remove `archive.rs`, `walk.rs`, `verify.rs`, `combined.rs`, and `config_archive/`.
- `crates/holo-tui`: `backups.rs`, `backups_view.rs`, `action.rs`, `shortcuts.rs`, `refresh.rs`, `help.rs`.
- `crates/holo-system`: `doctor.rs`.
- `crates/holo-agent`: `topics/backup.md`.
- `.github/workflows/docker.yml` and `crates/holo/tests/`: `backup.rs`, `cli.rs`, `system.rs`, `docker_real.rs`.
- `docs/`: `backup.md`, `configuration.md`, `getting-started.md`, `host-setup.md`, `tui.md`, `upgrade-notes.md`, `README.md`, and `AGENTS.md`.
