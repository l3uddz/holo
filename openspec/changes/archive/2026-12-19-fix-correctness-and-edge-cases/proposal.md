# Proposal

## Why

Beyond the critical security and signal/locking defects addressed in the first two changes, the codebase audit found verified correctness, parser, restore-cleanup, API, and host-diagnostics bugs across `holo-docker`, `holo-backup`, `holo-sys`, `holo-config`, `holo-cloudflare`, `holo-update`, `holo-system`, `holo-agent`, and `holo-tui`. Examples include a single non-UTF-8 file disabling DNS cleanup host-wide, four YAML scanner bugs in `local_yaml.rs`, leaked root-owned restore staging folders on interrupt, missing `rclone` environment sanitization, `Container::matches` matching hex ID prefixes before exact names (`db`), mixed block-group btrfs failures, and unbounded `holo system doctor` probe hangs.

There is no GitHub issue for this change. This change builds on `harden-security-and-data-safety` and `harden-signals-locking-and-tui`.

## What Changes

- **DNS & stack-scanning correctness (`holo-docker`)**:
  - Skip hidden and non-directory entries before UTF-8 conversion in `stacks::root_dirs` and propagate real errors instead of `Err(())`, so one non-UTF-8 regular/hidden file in any stack never disables DNS cleanup host-wide.
  - Replace `dns_plan::Ownership`'s implicit `active.is_empty()` inference with an explicit `Up`/`Down` mode enum so all-profile-inactive `up` is not misclassified as `down`.
  - Check inactive-profile network keys in `networks::plan(config, raw)` using `--no-interpolate` output, matching `ingress.rs`.
  - Match containers in `ops.rs` (`ps`, `logs`, `restart`, `exec`) against `com.docker.compose.project.working_dir` when present and still existing (matching `project.rs`), and surface unmarked empty stack directories as an issue in `overview.rs`.
  - Fix `Snapshot` symlink/directory/multi-error rollback handling (`files.rs`, `deploy.rs`), `mounts::checks` `PermissionDenied` and dangling-symlink parent handling (`mounts.rs`), `deploy::stop` `note_removed` ordering and secondary error warnings, `overrides::apply_flags` premature `✓ set/removed` logging, `upgrade_repo` cache-vs-rate-limit ordering, `git::offer_push` glob escaping and `MERGE_HEAD`/`CHERRY_PICK_HEAD`/rebase/detached-HEAD handling, `community.rs`/`questions.rs` TTY secret input sharing the same `BufRead` via `termios` `ECHO` toggle, `template_folder.rs` `O_NOFOLLOW`/`O_NONBLOCK`/bounded reads, `scaffold.rs` dangling-symlink/empty-dir cleanup and digest/repo validation, `questions.rs` duplicate choice rejection, `managed.rs` leading/trailing `-`, `conventions.rs` `.rfind` for `TZ`, `dotenv.rs` dangling `.env` symlink error, and `ingress.rs` `compose::unescape` on `tunnel_target`.
  - Eliminate eager O(N²) host-wide scans (`Deployment::elsewhere` as `OnceCell`, deferred `dns::gate` scan) and give `backup_view()` a unique staged filename.
- **YAML override scanner fixes (`holo-docker`)**: fix all four verified bugs in `local_yaml.rs` (skip literal block-scalar bodies in `check_service`, stop `skip_word` at `,`/`]`/`}`, ignore `:` inside `#` comments in plain `split_key`, and reject top-level YAML sequences in `Doc::locate`).
- **Backup, restore, and remote reliability (`holo-backup`)**:
  - Clean up root-owned `paths.stage` via `Helper::remove_cleanup` (bypassing `interrupt.cancelled()`) when `extract` or `stop_for_restore` fails/is interrupted, and preserve `helper.exchange` errors when `stopped.start()` also fails.
  - Use atomic `RenameFlags::EXCHANGE` in `config_archive::WritePlan::apply` and ensure read-only staged directories chmod writable before `TempDir` drop.
  - Use a typed `Aborted` error so `ENOSPC`-aborted parallel workers are not recorded as failed apps; thread cancellation and `manifest.host` re-verification into `Remote::download`'s post-download check.
  - Strip `RCLONE_LOG_FILE`, `RCLONE_SYSLOG`, `RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`, `RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, and `RCLONE_NO_CHECK_DEST` in `rclone.rs`.
  - Retry `Errno::RANGE` and skip vanished `Errno::NODATA` xattrs in `archive::pax_fields`; convert `stops::Container` to a named struct and match exact ID/name before hex prefix in `Container::matches`.
  - Fix minor backup edge cases: `meta.is_file()` + non-negative mtime in `config_archive/backup.rs`, `sent?` before `require_success` in `helper.rs`, preserving both `<ts>.partial` and `<ts>` in `combined::join`, re-checking `should_buffer(&meta)` after open in `walk.rs`, and keeping the lock without redundant `stops::recover` in `run.rs`.
- **Filesystem, config, and agent-guidance correctness (`holo-sys`, `holo-config`, `holo-agent`)**:
  - Fix `Dir::remove` (counter-unique aside name + `linkat` fallback when `RENAME_NOREPLACE` is unsupported) and `Dir::open` (`parent_dir` for bare relative dirs, distinct handling for `NOTDIR` vs `LOOP`).
  - Move stack nesting check into `Config::add_stack`'s locked callback and roll back `config.remove_stack` if `stack.mark()` fails in `stacks::add`; enforce absolute `XDG_CONFIG_HOME` per XDG spec in `holo-config` and `holo-backup/src/schedule.rs`.
  - Replace `guidance.rs::Record::save` with `holo_sys::fs::replace(..., AtomicWrite::durable())`, bound `Record::load`, eliminate `dir.entry` + `dir.read` double-open, and skip missing stacks in `guidance::folders()` instead of falling back to `stacks_dir`.
- **Cloudflare, update, and host diagnostics fixes (`holo-cloudflare`, `holo-update`, `holo-system`)**:
  - Select the unique `active` zone in `holo-cloudflare/src/zones.rs` (rejecting non-array results) and fail immediately on page 1 when `total_pages > PAGE_LIMIT` in `client.rs::list()`.
  - Use `MultiGzDecoder` in `holo-update/src/release.rs` and download/validate `SHA256SUMS` before downloading the archive in `update.rs` and `repos.rs`.
  - Support mixed block-group btrfs (`allocation/mixed/`) in `holo-system/src/btrfs.rs`, add a 10-second timeout (reporting `fail` and exiting 1) to `doctor::run_probe` plus `GITHUB_TOKEN`/`GH_TOKEN` credential reporting, and search for `"-"` from field 6 in `mountinfo.rs`.

No new commands, options, preferences (`holo config` keys or `HOLO_*` variables), or generated files are added or removed. Existing valid stacks deploy the same way. Note: `openspec/specs/stack-deployment/spec.md` (`Up on a stack with no services`) explicitly specifies that `holo docker up` falls through to Compose on an unmarked empty directory; this change preserves that existing `up` contract while surfacing unmarked empty directories in `holo tui`'s stack overview (`overview.rs`). The `.disabled` marker remains symlink-compatible as specified.

**Backwards compatibility & migration notes (`docs/upgrade-notes.md`)**:
- Hosts that previously set a relative `XDG_CONFIG_HOME` now have that relative value ignored per the XDG Base Directory Specification and fall back to `$HOME/.config/holo`. Add a migration note in `docs/upgrade-notes.md` and update `docs/configuration.md`.

### Non-goals

- High-severity security/data-safety fixes (`harden-security-and-data-safety`) and signal/TUI/network-lock hardening (`harden-signals-locking-and-tui`).
- Behavior-preserving crate splitting, monolith decomposition, and cross-crate DRY consolidation (`refactor-workspace-modularity-and-dry`).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `direct-dns`: ignore non-UTF-8 regular/hidden files during stack scanning, distinguish `up` with all profiles inactive from `down`, fail fast on page 1 when Cloudflare exceeds the page limit, and pick the unique active Cloudflare zone (building on C1's `direct-dns` update).
- `compose-generation`: check inactive-profile network keys against generated link-network keys.
- `service-management`: fix `compose.local.yml` block-scalar/flow/comment/top-level-sequence parsing, defer flag-edit completion logs until after save/validation, tighten image digest/repo validation, and match managed containers by `working_dir` when present and still existing.
- `stack-deployment`: propagate mount permission errors, preserve dangling symlink parents, ignore `..` bind paths, fix `Snapshot` symlink/multi-error rollback and `down` note ordering, and skip the git commit offer during merge/cherry-pick/rebase/detached-HEAD while resolving upstream without globbing.
- `stack-selection`: enforce stack nesting under the config lock and roll back `stack add` on `.holo-stack` write failure.
- `community-templates`: reject duplicate choice values, check template folders with `O_NOFOLLOW | O_NONBLOCK` and bounded reads, handle dangling service dirs cleanly, and keep TTY secret input synced with stdin.
- `backup`: classify `ENOSPC`-aborted workers separately from failed apps, handle live xattr races without failing archives, and prefer exact container IDs/names over hex ID prefixes.
- `backup-remote`: strip additional disruptive `RCLONE_*` env vars, make post-download verification cancellable and re-check `manifest.host`, and preserve distinct same-timestamp `.partial` and finished runs in `backup ls --all`.
- `backup-schedule`: ignore non-absolute `XDG_CONFIG_HOME` per XDG spec.
- `restore`: clean up root-owned staging directories on interrupted/failed extract or container stop, and swap existing config/stacks atomically without leaking read-only staged directories.
- `updates`: support multi-member gzip release archives, fetch `SHA256SUMS` before downloading archives, and serve cached template repositories even after another repository hits a rate limit.
- `host-preferences`: ignore non-absolute `XDG_CONFIG_HOME` per XDG spec.
- `agent-guidance-files`: skip missing stack directories instead of falling back to `stacks_dir`, and save/read the offered-folders record safely with `O_NOFOLLOW`, bounded reads, and durable atomic replacement.
- `btrfs-status`: support mixed data+metadata block-group btrfs filesystems (`allocation/mixed/`).
- `system-doctor`: enforce a 10-second timeout (`fail`, exit 1) on `docker`/`compose`/`rclone` probes and include `GITHUB_TOKEN`/`GH_TOKEN` in `credentials`.
- `terminal-ui`: surface unmarked empty stack directories as a stack issue in the Stacks overview.

## Impact

- Crates updated: `holo-sys`, `holo-config`, `holo-docker`, `holo-backup`, `holo-cloudflare`, `holo-update`, `holo-system`, `holo-agent`, `holo-tui`.
- Tests: unit tests in each crate plus end-to-end tests across `crates/holo/tests/*.rs`.
- Docs: update `docs/upgrade-notes.md`, `docs/configuration.md`, `docs/services.md`, `docs/deploy.md`, `docs/backup.md`, `docs/updating.md`, `docs/host-setup.md`, and `AGENTS.md` (for `HOLO_TEST_PROBE_TIMEOUT_MS`).
