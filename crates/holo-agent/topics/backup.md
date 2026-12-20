# Backup and restore

How to include a service in backups, and how to back up, verify and restore.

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
  `holo.backup.skip`, `holo.backup.exclude` (one pattern per line) and
  `holo.backup.stop: "false"` to keep a container running.
- Patterns use `.gitignore` syntax, relative to the app folder.
- The preview and debug log mask stored values in exclusions. The manifest
  keeps the full patterns.

## Back up

1. Plan first: `holo backup create --dry-run`. Read every warning and note.
2. Back up all apps when the user asks: `holo backup create`.
3. Back up one app: `holo backup create <service>`. Add an exclusion for one
   run: `holo backup create <service> --exclude <path>`.
4. Use `holo backup create --live` only when the user accepts files from
   different moments.

A run holds the configuration, `env.toml`, every registered stack and the
app data. It leaves out `.compose.auto*.yml`. Runs contain secrets: never
copy or share one.

With `backup_remote` set, `backup_keep_local` can be `0` to stage one run at
a time and remove the local copy only after upload and post-upload
verification succeed. On upload or check failure, the run stays in
`backup_dir` until `holo backup upload` succeeds. While `backup_keep_local`
is `0`, holo caches non-secret last-run sizes in `backup-last-run.toml`
next to `config.toml` so free-space checks, `backup_min_free`, `--dry-run`,
and missing-data checks keep working when `backup_dir` is empty.

holo uploads to a Google Drive remote in 128 MiB chunks, which can use
512 MiB of memory for four files at once. On a host with little memory,
suggest a smaller `chunk_size`, such as `32M`, under the Drive remote in the
file that `rclone config file` names. holo keeps that value. Change that file
only when the user asks, and never print it: it holds credentials.

## List and verify runs

- `holo backup ls`: local runs, newest first.
- `holo backup ls --all`: local and remote runs in one list.
- `holo backup show latest` or `holo backup show <run>`: prints the
  manifest details of a finished run (metadata, archives, exclusions,
  skipped files, errors).
- `holo backup verify latest` or `holo backup verify <run>`: checks the
  hashes and archives of a run.
- `holo backup rm <run>`: removes a local run (`YYYYMMDDTHHMMSSZ` or
  `YYYYMMDDTHHMMSSZ.partial`) from `backup_dir` only (ask the user first).
- `holo backup upload`: uploads missing runs to `backup_remote`.
- `holo backup download <run>`: copies a run from the remote.

## Restore

Restore only when the user asks.

1. Preview: `holo restore <run> <service> --dry-run`.
2. Show the user the result and get a yes.
3. Run `holo restore <run> <service>`.

If `backup_keep_local` is `0` and `backup_dir` is empty, run
`holo backup download latest` (or `holo backup download <run>`) before
`holo restore latest`.

An app restore stops the app's containers and keeps the old data as
`.<service>.replaced-<time>` in `data_dir`. On btrfs, restore also preserves
`+C` (`nodatacow`) on directories declared with `holo.btrfs.nocow`. Never add
`--discard-old`, `--overwrite-config`, `--config` or `--apps` unless the user
asks. A restore without an address also writes the configuration and stacks.

Keep the active configuration, `env.toml`, `backup-last-run.toml`, locks and
recovery journal outside the app folder. A restore checks both links and
their targets.

## Schedule

- Show it: `holo backup schedule show`. Turn it off: `holo backup schedule off`.
- Set it when the user asks: `holo backup schedule daily --at 03:00` or
  `holo backup schedule weekly --day sun --at 03:00`.

## Check

- After you add a service, run `holo backup create --dry-run` and make sure
  it lists the new app without a warning.

Details: https://l3uddz.github.io/holo/backup.html
