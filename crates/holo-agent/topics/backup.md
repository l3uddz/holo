# Backup and restore

How to include a service in backups, and how to back up, verify, prune, and
restore with Restic.

## Requirements

- Static `restic` 0.18.0 or newer on `PATH` (for example `mise use -g restic`).
  Dynamic builds are refused before stopping containers.
- `RESTIC_PASSWORD` set with `holo env set RESTIC_PASSWORD` (or in the process
  environment). Remind the user to keep an offline copy: without the password,
  backups cannot be decrypted or restored.
- `rclone` on `PATH` when `backup_remote` is set (supports Google Drive,
  Cloudflare R2, S3, SFTP, and any other rclone backend).

## Make a service backup-ready

- Keep its data in a real folder at `${HOLO_DATA_DIR}/<service>`, named like
  the service folder. A backup covers that folder.
- Keep that folder outside every registered stack folder.
- Use bind mounts, not named volumes. holo warns about named volumes and
  about bind sources under `data_dir` outside the app folders: they are not
  in the backup.
- Set rules in `backup.toml` next to the service's `compose.yml`:

  ```toml
  skip = false
  exclude = ["/cache/", "*.tmp", "logs/**/debug.log"]
  ```

- Or set labels on the Compose service that binds the app folder:
  `holo.backup.skip`, `holo.backup.exclude` (one pattern per line, with `$$`
  for a literal `$`), and `holo.backup.stop: "false"` to keep a container
  running.
- Patterns use `.gitignore` syntax, relative to the app folder. Excluded
  directories stay empty in snapshots; device nodes and FIFOs are skipped with
  a warning; sockets are skipped silently.

## Back up

1. Plan first: `holo backup create --dry-run`. Read every warning and note.
2. Back up all apps when the user asks: `holo backup create`.
3. Back up one app: `holo backup create <service>`. Add an exclusion for one
   run: `holo backup create <service> --exclude <path>`.
4. Use `holo backup create --live` only when the user accepts files from
   different moments.

Each run writes encrypted, deduplicated Restic snapshots under one UTC
timestamp: one `kind:app` snapshot per app and one `kind:config` snapshot
holding `manifest.toml`, `config.toml`, `env.toml`, and every registered stack
(excluding `.compose.auto*.yml`).

- `backup_keep_local >= 1` (default `1`): writes to `<backup_dir>/repo` and,
  when `backup_remote` is set, copies missing runs to
  `<backup_remote>/<host>/repo` with `restic copy`. Local retention uses
  keep-last only (`backup_keep_local`).
- `backup_keep_local = 0` (requires `backup_remote`): streams app data directly
  from the `--network none` helper container through a private Unix-socket
  `rclone` bridge into `<backup_remote>/<host>/repo`, without creating a local
  repository.
- Remote retention keeps the union of `backup_keep_remote` (default `14`,
  `0..=1000`) and optional GFS keys `backup_keep_daily`, `backup_keep_weekly`
  (ISO weeks), and `backup_keep_monthly` (`0..=1000`, evaluated in `timezone`
  or UTC when unset). Failed and incomplete runs are capped at the newest `2`
  without displacing healthy runs.
- Non-secret run metadata, deferred prune flags, and per-repository scheduled
  verification progress live in `backup-state.toml` next to `config.toml`
  (mode `0600`).
- For Google Drive remotes, holo sets `RCLONE_DRIVE_CHUNK_SIZE=128M` unless
  the user configured `chunk_size` in rclone's config or set
  `RCLONE_DRIVE_CHUNK_SIZE`. Never print `rclone`'s config file: it holds
  credentials.

## List, verify, prune, and remove

- `holo backup ls`: runs in the active repository, newest first.
- `holo backup ls --remote`: runs on `backup_remote` (add `--host <host>` for
  another host).
- `holo backup ls --all`: local and remote runs in one list.
- `holo backup show latest` or `holo backup show <run> --remote`: prints the
  manifest details of a finished run with secrets masked.
- If the run name contains an invalid date or time, the list and details
  show the name without an age.
- `holo backup verify` or `holo backup verify --remote --read-data-subset 5%`:
  runs `restic check` under the backup lock (`--read-data` checks all pack
  data; `--host <host>` implies `--remote`).
- `holo backup prune` or `holo backup prune --remote --dry-run`: runs
  `restic prune` under the backup lock (default `--max-unused 5%`).
- `holo backup rm <run>` or `holo backup rm <run> --remote`: unpublishes and
  forgets a run's snapshots and prunes the repository (ask the user first).
- `holo backup upload`: copies missing local runs to `backup_remote` and
  applies remote and local retention (or applies remote retention and pending
  prune when `backup_keep_local = 0`).

## Restore

Restore only when the user asks. Remote runs restore directly without a
separate download step.

1. Preview: `holo restore <run> <service> --dry-run` (add `--remote` for a
   remote run, `--host <host>` for another host, or `--repo <path>` for an
   explicit local repository).
2. Show the user the result and get a yes.
3. Repeat the exact preview command from step 1 with only `--dry-run` removed
   (keeping any `--remote`, `--host <host>`, or `--repo <path>` flags), such as
   `holo restore <run> <service>` or
   `holo restore <run> <service> --remote --host <host>`.

An app restore stops the app's containers, preserves root metadata and POSIX
ACLs, remaps recorded `uid`/`gid` (preserving `security.capability` and
timestamps), keeps old data as `.<service>.replaced-<time>` in `data_dir`, and
on btrfs marks declared `holo.btrfs.nocow` directories `+C` and reflink-seeds
unchanged regular files from the live folder (skipping `holo.btrfs.nocow`
directories and live `+C` files). On btrfs, when full-copy free space is too
low for a single-app apps-only restore beside a live folder, holo defers the
check until after seeding and requires Restic's delta estimate plus a safety
reserve before stopping containers (`--dry-run` warns without starting a
helper), and deleting `.<service>.replaced-<time>` reclaims only extents that
changed. Never add
`--discard-old`, `--overwrite-config`, `--config`, or `--apps` unless the user
asks. A restore without an address also restores configuration and stacks.

Keep the active configuration, `env.toml`, `backup-state.toml`, locks, and
recovery journal outside the app folder. A restore checks both links and their
targets.

## Schedule

- Show it: `holo backup schedule show`. Turn it off: `holo backup schedule off`.
- Set it when the user asks: `holo backup schedule daily --at 03:00` or
  `holo backup schedule weekly --day sun --at 03:00`.
- Scheduled runs (`holo backup create --scheduled`) automatically run
  `restic check` on due active repositories after clean maintenance using
  `backup_verify_days` (default `7`, `0` disables) and `backup_verify_data`
  (default `rotate/20`, or `rotate/<t>`, `off`, `all`, `<p>%`, `<n><K|M|G|T>`),
  and include the `Verify` line in Pushover summaries when configured.

## Check

- After you add a service, run `holo backup create --dry-run` and make sure
  it lists the new app without a warning.

Details: https://l3uddz.github.io/holo/backup.html
