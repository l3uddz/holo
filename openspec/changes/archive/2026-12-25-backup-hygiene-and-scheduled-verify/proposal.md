# Proposal

## Why

Scheduled holo backups already handle retention expiry and automatic `restic prune`, but four small gaps keep remote repositories from being completely hands-off against Restic best practices:

1. **No automated integrity checks**: `holo backup verify` (`restic check`) only runs manually, so silent pack corruption or bit rot on a remote or local repository goes undetected during unattended scheduled backups.
2. **Host-side `restic` writes temporary packs to `/tmp`**: Containerized app backups use disk-backed `$XDG_CACHE_HOME/holo/restic-tmp` as `TMPDIR`, but host-side `restic prune`, `restic copy`, and `restic backup` fall back to `/tmp` (often RAM-backed `tmpfs`), risking out-of-space errors when repacking 64 MiB packs on low-RAM hosts.
3. **Stale Restic cache directories accumulate forever**: holo pins `RESTIC_CACHE_DIR` to `$XDG_CACHE_HOME/holo/restic` without cleaning old caches, leaving unused repository caches and crashed `restic-check-cache-*` directories on disk indefinitely.
4. **Helper bridge omits `--b2-hard-delete`**: Host-side `restic` passes `--b2-hard-delete` to `rclone serve restic --stdio` by default, while holo's container bridge omits it, causing Backblaze B2 direct-to-remote runs to leave soft-deleted lock files hidden on the remote.

## What Changes

- **Unconditional `--b2-hard-delete` on the host-side rclone bridge**:
  - Pass `--b2-hard-delete` to `rclone serve restic --stdio` unconditionally in the helper container bridge, matching Restic's own default `rclone.args`. Do not branch on remote type; rclone ignores `--b2-hard-delete` on non-B2 backends such as R2, S3, Google Drive, and SFTP.
- **Disk-backed `TMPDIR` for real locked host-side `restic` commands**:
  - For real (non-dry-run) locked host-side `restic` commands (`backup create`, `upload`, `prune`, `verify`, `rm`, and `restore`), ensure `$XDG_CACHE_HOME/holo/restic-tmp` (or `$HOME/.cache/holo/restic-tmp`, falling back to the system temp directory if neither is available) exists as a user-owned mode-`0700` directory and pass an ephemeral per-invocation mode-`0700` subdirectory inside it as `TMPDIR` on the child `restic` command only.
  - Keep ephemeral password files in `$XDG_RUNTIME_DIR` when available and owned by the current user (falling back to the system temp directory otherwise), always outside the child `restic` `TMPDIR` subdirectory.
  - Unlocked read-only commands (`ls`, `show`, TUI refresh) and dry runs (`backup create --dry-run`, `backup prune --dry-run`, `restore --dry-run`) never create `restic-tmp`.
- **Lock-coordinated automatic stale Restic cache cleanup and dry-run isolation**:
  - After a real (non-dry-run) locked backup command (`backup create`, `upload`, `prune`, `verify`, or `rm`) succeeds without interruption and `RESTIC_CACHE_DIR` is a user-owned real directory, run `restic cache --cleanup --no-size` once under a non-blocking exclusive advisory lock on `<cache_dir>/.holo-cache.lock`, removing stale repository caches and abandoned `restic-check-cache-*` directories older than 30 days. Skip cleanly if busy, and emit a sanitized warning on non-zero exit or non-empty stderr (even when Restic exits `0` after partial removal warnings) without failing the command.
  - Every cache-using `restic` invocation (host-side commands, containerized `holo-helper` backups, and unlocked readers `ls`/`ls --all`/`show`/TUI refresh) coordinates via a non-blocking shared advisory lock on `<cache_dir>/.holo-cache.lock` when `cache_dir` exists, falling back to `--no-cache` if cleanup holds the exclusive lock or the lock cannot be opened safely.
  - Dry runs (`backup create --dry-run`, `backup prune --dry-run`, `restore --dry-run`) pass `--no-cache` on all Restic calls (including preflight reads), never open `.holo-cache.lock`, never create or refresh `RESTIC_CACHE_DIR`, and never run cache cleanup. Unlocked read-only commands, `restore`, failed commands, and post-signal cleanup never run cache cleanup.
- **Automatic periodic integrity checks inside the single scheduled backup (`holo backup create --scheduled`)**:
  - Keep a single systemd timer and service (`holo-backup.timer` / `holo-backup.service`).
  - Add two host preferences with safe zero-config defaults:
    - `backup_verify_days` (`HOLO_BACKUP_VERIFY_DAYS`, default `7`, range `0..=365`): minimum calendar days between automatic scheduled repository checks (evaluated in `timezone`, or UTC when unset). `0` turns automatic scheduled checks off.
    - `backup_verify_data` (`HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`): how much pack data scheduled verification reads — `off` (structural verification of metadata, indexes, snapshots, and trees; no `--read-data*` pack checks), `all` (`--read-data`), `rotate/<t>` (`2..=256`, deterministic pack-ID buckets via `--read-data-subset <n>/<t>` advancing `1/<t>` through `<t>/<t>`, reading roughly `1/<t>` of packs per check and covering packs that remain present across a full `<t>`-check cycle), `<p>%` (`0 < p <= 100`, random subset percentage), or `<n><K|M|G|T>` (approximate data target converted by Restic to whole packs, reading at least one pack when packs exist).
  - Pass `--retry-lock 30s` to `restic check` (both manual `holo backup verify` and scheduled checks) so checks tolerate brief remote lock-deletion propagation. Manual `holo backup verify` does not update scheduled verification state.
  - After a clean scheduled backup and its maintenance (upload, retention, and prune) succeed, check each due active repository for this host (local when `backup_keep_local >= 1`, remote when `backup_remote` is set) while still holding the exclusive backup lock.
  - Persist per-host, per-repository (`local` and `remote`) verification state (`repo_id`, `last_date`, `next_slice`, `slice_total`) in `<config_dir>/backup-state.toml` (mode `0600`), updating entries in place so healthy-run metadata and verification state never overwrite each other. Missing or changed `repo_id` starts immediately at slice `1`, and a `last_date` more than one calendar day in the future self-heals by running immediately.
  - Skip scheduled verification when the backup or maintenance already failed or was interrupted, leaving due state unchanged.
  - When a scheduled verification check fails, warn with the sanitized error, exit `1`, and keep the failing slice due. When interrupted (`SIGINT`/`SIGTERM`/`SIGHUP`), stop remaining checks, preserve the interrupted repo's state, report that the backup run was saved and verification was interrupted, and exit `130`.
  - Extend `holo backup schedule show`'s existing stderr hint for schedules installed by an older holo (without `--scheduled`) so it also warns when `backup_verify_days >= 1`, not only when Pushover is configured.
- **Pushover notification summary for scheduled verification**:
  - Add a bold `<b>Verify</b>` line to scheduled Pushover finish messages whenever verification ran (using `slice <n>/<t>`, `structure only`, `all data`, `<p>% data`, or `<n><K|M|G|T> data`), omitted when verification did not run.
  - Place `<b>Verify</b>` in the fixed summary tail so long app lists never truncate it, alert with `Backup failed on <host>` at priority `1` on verification failure, and alert with `Backup interrupted on <host>` at priority `1` (`the run was saved; verification was interrupted`) when interrupted during verification.
- **Documentation and agent guide updates**:
  - Update `docs/backup.md`, `docs/configuration.md`, `docs/upgrade-notes.md`, `crates/holo-agent/topics/backup.md`, and `AGENTS.md`.

### Scope and non-goals

- **GitHub issue**: None (no issue exists for this change).
- **Non-goals**:
  - Adding a second systemd timer or changing `holo-backup.timer` / `holo-backup.service` unit files.
  - Running automatic verification on manual `holo backup create` or `holo backup create --dry-run`.
  - Adding a `verify:` line to `holo backup schedule show`.
  - Detecting or branching on the rclone remote backend type for `--b2-hard-delete`.
  - Running automatic `restic repair` or automatic test restores.
- **Commands, options, preferences, and generated files**:
  - Commands/options: no new commands or flags; `holo backup create --scheduled` gains periodic post-maintenance verification and Pushover verify reporting; `holo backup verify` (and scheduled checks) gain `--retry-lock 30s`; `holo backup schedule show` extends its older-schedule stderr note to cover `backup_verify_days >= 1`; real locked `backup create`, `upload`, `prune`, `verify`, `rm`, and `restore` gain disk-backed `TMPDIR` on host-side `restic` invocations; real locked `backup create`, `upload`, `prune`, `verify`, and `rm` run lock-coordinated `restic cache --cleanup --no-size` on success; dry runs pass `--no-cache`; the helper rclone bridge adds `--b2-hard-delete`.
  - Preferences added: `backup_verify_days` (`HOLO_BACKUP_VERIFY_DAYS`, default `7`) and `backup_verify_data` (`HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`).
  - State file changed: `<config_dir>/backup-state.toml` (mode `0600`) gains optional per-host `local_verify` and `remote_verify` tables (`repo_id`, `last_date`, `next_slice`, `slice_total`), backward-compatible with existing files.
  - Generated Compose and systemd unit files: none changed.
- **Compatibility and migration**:
  - Existing stacks deploy the same way after this change.
  - Existing `backup-state.toml` files without verification fields deserialize cleanly.
  - Schedules installed with `--scheduled` (holo 0.17.0 and later) activate automatic verification automatically after upgrading. Schedules installed by an older holo whose `holo-backup.service` runs plain `holo backup create` without `--scheduled` keep running manual backups and skip automatic verification until reinstalled with `holo backup schedule ...`; `holo backup schedule show` notes this on stderr.
  - On a local-only host with `backup_verify_days >= 1`, an unloadable `timezone` now causes `holo backup create --scheduled` to fail upfront before writing snapshots; setting `backup_verify_days 0` disables verification and skips timezone loading on local-only hosts.
  - Add a migration note in `docs/upgrade-notes.md` covering older schedules without `--scheduled`, the first scheduled check after upgrading, and how to tune or disable `backup_verify_days` / `backup_verify_data`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: Add `backup_verify_days` (`HOLO_BACKUP_VERIFY_DAYS`, default `7`) and `backup_verify_data` (`HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`) with validation, defaults, and exported `HOLO_*` variables.
- `backup`: Set disk-backed `TMPDIR` on real locked host-side `restic` commands, run lock-coordinated `restic cache --cleanup --no-size` after real locked backup commands succeed, isolate dry runs with `--no-cache`, pass `--retry-lock 30s` to `restic check`, and store per-repository verification state (keyed by Restic repository ID) in `backup-state.toml`.
- `backup-remote`: Pass `--b2-hard-delete` unconditionally on the host-side `rclone serve restic --stdio` helper bridge.
- `backup-schedule`: Run periodic `restic check` verification during `holo backup create --scheduled` after clean backup maintenance, persist slice progress on success, handle failure and interruption cleanly, warn on older schedules lacking `--scheduled` when verification is enabled, and report verification results in Pushover notifications.
- `agent-guide`: Mention `backup_verify_days`, `backup_verify_data`, and automatic scheduled verification in `holo agent backup`.

## Impact

- `crates/holo-config`: `key.rs`, `lib.rs` tests.
- `crates/holo-backup`: `bridge.rs`, `restic.rs`, `helper.rs`, `restic_helper.rs`, `signals.rs`, `schedule.rs`, `run/mod.rs`, `run/state.rs`, `run/verify.rs` (new module for scheduled verification planning and execution), `notify.rs`, `remote.rs`, `inspect.rs`, `restore.rs`.
- `crates/holo-agent`: `topics/backup.md`.
- `crates/holo/tests/`: `cli.rs`, `backup.rs`.
- `docs/`: `backup.md`, `configuration.md`, `upgrade-notes.md`, and `AGENTS.md`.
