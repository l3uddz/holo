# Proposal

## Why

`backup_keep_local` currently requires at least `1`, and holo deletes the previous local run only after a new run finishes and uploads. That forces `backup_dir` to hold two full backup runs at once. On hosts with large app folders and a remote backup target (`backup_remote`), one backup stages and uploads cleanly, but the next run fails for lack of local staging space because the previous run still occupies `backup_dir`.

## What Changes

- **Allow `backup_keep_local = 0`**: Expand `backup_keep_local` validation from `1..=1000` to `0..=1000` (keeping the default at `1` and keeping `backup_keep_remote` at `1..=1000`).
- **Require `backup_remote` when `backup_keep_local = 0`**:
  - Refuse `holo backup create` (including `--dry-run`) before writing or deleting anything when `backup_keep_local` is `0` and `backup_remote` is unset, so holo never deletes the only copy of a backup.
  - Warn when the user runs `holo config set backup_keep_local 0` while `backup_remote` is unset, or `holo config unset backup_remote` while `backup_keep_local` is `0`.
- **Zero-local-retention pruning after verified upload**:
  - When `backup_keep_local = 0` and `backup_remote` is set, stage the new run in `backup_dir`, upload it to `backup_remote`, run post-upload verification (`rclone check` / `rclone cryptcheck` and `manifest.toml` verification), and only after verification succeeds remove the local run folder (and any older uploaded local runs of this host) in both `holo backup create` and `holo backup upload`.
  - If remote listing, upload, or post-upload verification fails (for example, a Google Drive daily upload limit), keep the local run in `backup_dir` for later retry with `holo backup upload`.
  - Keep runs belonging to other hosts and non-run files/folders untouched.
- **Persistent last-known run estimate cache**:
  - When `backup_keep_local = 0`, cache the newest healthy run's non-secret size and stack/app metadata per host in `<config_dir>/backup-last-run.toml` (mode `0600`, protected alongside `backup-stopped` during restore) when a healthy run finishes or before local retention removes it.
  - Use the newest healthy local run in `backup_dir` whenever one exists, falling back to the cached metadata only when `backup_dir` has no healthy local run for this host, so `backup_min_free`, pre-backup free-space checks, `--dry-run` size estimates, archive progress `~<total>`, and missing-app-data mount safeguards continue working when `backup_dir` is empty while default (`backup_keep_local >= 1`) hosts stay untouched.
- **Updated output, notifications, agent topic, and docs**:
  - Update `holo backup create --dry-run` retention preview to report when the new run will be removed locally after verified upload.
  - Update Pushover scheduled backup summaries to clarify when the local copy of the current run was removed after upload.
  - Update `crates/holo-agent/topics/backup.md`, `docs/backup.md`, and `docs/configuration.md`.

### Scope and non-goals

- **GitHub issue**: None (no issue exists for this change).
- **Non-goals**:
  - Streaming archives directly to `rclone` without staging in `backup_dir`.
  - Allowing `backup_keep_remote = 0`.
  - Making `holo backup create --dry-run` invoke `rclone` to read remote manifests.
- **Commands, options, preferences, and generated files**:
  - Commands/options: no new commands or flags; `holo backup create` (and `--dry-run`), `holo backup upload`, `holo config set`, and `holo config unset` gain `backup_keep_local = 0` handling.
  - Preferences changed: `backup_keep_local` (`HOLO_BACKUP_KEEP_LOCAL`) accepts `0..=1000` (default remains `1`).
  - State file added: `<config_dir>/backup-last-run.toml` (mode `0600`, stores per-host last healthy run timestamp, stack presence flag, config archive size, and per-app archive sizes; no secrets, file contents, or exclusion patterns).
  - Generated Compose files: none changed.
- **Compatibility and migration**:
  - Existing hosts keep `backup_keep_local = 1` by default and deploy/back up identically. No migration note in `docs/upgrade-notes.md` is needed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: Allow `backup_keep_local` in `0..=1000` (keeping `backup_keep_remote` in `1..=1000`), and warn when setting `backup_keep_local` to `0` without `backup_remote` or unsetting `backup_remote` while `backup_keep_local` is `0`.
- `backup`: Require `backup_remote` when `backup_keep_local` is `0`, define `backup_keep_local = 0` local retention and `--dry-run` preview behavior, and persist last-known healthy run size metadata so space checks, `backup_min_free`, progress totals, and missing-app-data checks still work when `backup_dir` is empty.
- `backup-remote`: Prune uploaded local runs (including the newly uploaded run) in `holo backup create` and `holo backup upload` when `backup_keep_local` is `0` only after post-upload verification succeeds, keeping failed/unverified uploads locally for retry.
- `backup-schedule`: Clarify Pushover cleanup summary wording when `backup_keep_local` is `0` removes the local copy of the just-uploaded run.
- `restore`: Protect `<config_dir>/backup-last-run.toml` as an active holo config-folder file alongside `locks` and `backup-stopped`.
- `agent-guide`: Document `backup_keep_local = 0` in the `backup` topic.

## Impact

- `crates/holo-config`: `key.rs`, `cli.rs`.
- `crates/holo-backup`: `retention.rs`, `run/mod.rs`, `run/estimate.rs`, `run/archive_run.rs`, `run/retention_run.rs`, `remote.rs`, `notify.rs`, `restore.rs`.
- `crates/holo-agent`: `topics/backup.md`.
- `crates/holo/tests/`: `cli.rs`, `backup.rs`.
- `docs/`: `backup.md`, `configuration.md`, and `AGENTS.md`.
