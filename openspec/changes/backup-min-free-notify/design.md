# Design

## Context

- `run.rs` builds an `Estimate` from the newest healthy local run, and `check_free_space` fails when the estimate is larger than the free space (0.16.0). The dry run prints the free space and the estimate.
- `schedule.rs` writes `holo-backup.service` with `ExecStart=<holo> backup create`, and `schedule show` reads the timer and the last result from systemd.
- `holo-http` gives an `Agent` with TLS and no redirects, the `Secret` type, `describe` for errors without URLs, and `test_origin` for debug-only test servers.
- `holo env` stores variables in `env.toml` (mode 0600) and exports them to holo's child processes. `CLOUDFLARE_API_TOKEN` already uses it.

## Decisions

### `backup_min_free`

- **Key.** The key lives in `holo-config/src/key.rs`, with no default.
  - Validation accepts a plain whole number of bytes, or a whole number with the suffix `K`, `M`, `G` or `T`, each optionally followed by `iB`, in binary units.
  - Parsing uses checked decimal parsing and checked multiplication into `u64`, so `16777216T` is refused as too large. `0` is valid and means no minimum.
  - It refuses anything else, and names the accepted forms.
  - `holo config get` shows the value as the user typed it.
- **Parsing.** A small `parse_size` in `holo-config` turns the value into bytes. `holo-backup` reads it through a `Config` accessor, the same way `backup_keep_local` is read.
- **Check, in this order,** in `run.rs`, before the first stop:
  1. When `estimate > free`, the 0.16.0 error stays as it is: the run cannot fit.
  2. Otherwise `after = free - estimate`, where the estimate is 0 when there is none, so a first run compares the free space with the minimum.
  3. When `after < min_free`, the run is skipped. `after == min_free` goes on.
- **Skip message.** It names the free space, the estimate, the space left after the run and the minimum: `skipped the backup: backup_dir has 150.0 GiB free, the new run needs about 80.0 GiB, which would leave 70.0 GiB, less than backup_min_free 100.0 GiB. Free space, or lower backup_min_free`.
  - The skip is a typed `Skipped` error, so the binary prints it as a warning, not as `✗`, and exits with 1.
  - The scheduled path can tell a skip from a failure. With exit 1, the oneshot service fails, so `holo backup schedule show` shows `failed` while Pushover says `skipped`. That is intended: the user must learn that a scheduled backup was missed. The docs name both labels.
- **What a skip leaves out.** No retention deletion, no upload and no container stop. The cleanup that runs before planning, of stale snapshots and helpers, runs as now.
- **Dry run.**
  - It prints `· <free> free at <dir>, estimated run size <estimate>, <after> left after the run`.
  - When the real run would skip, it warns `! the run would be skipped: …` with the same sizes. It then prints none of the actions it would take: no stops, no upload and no removals.
  - It still exits 0, unless planning itself fails.

### `--scheduled` and the service file

- `holo backup create` gets a hidden `--scheduled` flag. The service file's `ExecStart` becomes `<holo> backup create --scheduled`.
- The TUI palette leaves the flag out, because it is hidden.
- `schedule show` reads `ExecStart` from `systemctl --user show holo-backup.service -p ExecStart`. When that lacks `--scheduled` and `backup_notify` is set, it notes `the schedule was set by an older holo and sends no notifications; run holo backup schedule <daily|weekly> again`.
- `schedule show` adds the line `notify: pushover` or `notify: off`.

### Notifications

- **Module.** A new module `holo-backup/src/notify.rs` with a `Notifier`. `Notifier::from_config(config, scheduled)` returns `None` unless the run is scheduled and `backup_notify` is `pushover`. The promise of a start and an end message holds only once the config, and with it the notification settings, has loaded.
- **Credentials.**
  - holo reads `PUSHOVER_APP_TOKEN` and `PUSHOVER_USER_KEY` with `Config::variable`. That is the `holo env` store, or the same name in holo's own environment, which overrides it as for any stored variable. holo keeps them as `Secret`.
  - When either is missing, holo warns once, `backup_notify is pushover, but PUSHOVER_APP_TOKEN or PUSHOVER_USER_KEY is not set; set them with holo env set`, and the backup goes on.
  - Like every `holo env` value, they are stored in `env.toml` (mode 0600), saved in the config archive of each backup, and exported to `docker compose` and plugins. The docs say so.
- **Request.**
  - `POST https://api.pushover.net/1/messages.json` with a form body: `token`, `user`, `title`, `message` and `priority`.
  - holo uses `holo_http::agent(direct)`, where `direct` is true only for the debug test origin, so a proxy never sees the test credentials. This is the Cloudflare client's pattern.
  - Each request has its own 10 s deadline, not the agent's default. Redirects are not followed.
  - Debug builds read `HOLO_PUSHOVER_API` through `test_origin` for the tests.
  - A status other than 200, or a JSON body without `"status":1`, counts as a failure. holo warns `could not send the Pushover notification: <describe or status>`. The warning never names the URL, the body or the secrets.
- **When the messages go.**
  - The start message goes once the apps are resolved and the run has its name, before the space check.
  - When something fails before that point, such as a held lock or a planning error, no start message goes. One `Backup failed on <host>` message goes instead, with a short reason, such as `another backup command holds the lock` or `planning failed`.
  - Every later exit path sends exactly one end message.
- **Messages.**
  - **Titles:** `Backup started on <host>`, `Backup finished on <host>`, `Backup failed on <host>`, `Backup skipped on <host>` and `Backup interrupted on <host>`. `<host>` is the host name that the remote folder already uses.
  - **Start body:** the run name and the apps, such as `20261202T030000Z · 3 apps: plex, sonarr, radarr`.
  - **End body:** one fact per line:
    - the run and its duration (`20261202T030000Z in 14m 02s`);
    - the apps with their sizes and the run size (`3 apps, 38.4 GiB: plex 36.0 GiB, sonarr 1.2 GiB, radarr 1.2 GiB`);
    - the failed apps, with a short category, not the raw error (`failed: plex (archive)`);
    - the upload of this run (`uploaded`, `upload failed`, or `no remote`). An older run that failed to upload adds `1 older run is not on the remote yet`;
    - the runs actually removed (`removed 1 local run, 1 remote run`), counted as each deletion succeeds;
    - the free space (`backup_dir has 120.3 GiB free`).
  - **Skip body:** the four sizes of the skip message.
  - **Interrupted body:** what holo had done: `the run was not saved`, or `the run was saved; the upload was interrupted`.
  - **Length:** holo cuts the title to 250 characters and the body to 1,024, Pushover's limits. The `…` that ends a cut text counts within the limit.
  - **Priority:** finished uses 0. Failed, skipped and interrupted use 1.
- **Collecting the facts.**
  - A small `Summary` struct collects the facts as the run goes, and is only built when a `Notifier` exists.
  - It keeps the publication and the upload of this run apart from the overall exit code, because app, upload and retention failures all end in exit 1.
  - It records each deletion when it succeeds.
- **Interrupt.**
  - The signal handler stays alive until the end message is decided, so a signal during the upload is seen.
  - After holo's own cleanup, holo sends the interrupted message within the 10 s deadline, and exits as now with 128 plus the signal.
  - A second signal ends holo at once, as now, and the message may not go. This is best effort.
- **Test message.**
  - `schedule daily|weekly` sends `holo notifications work on <host>` after it installs the timer, when `backup_notify` is set.
  - A failed test only warns, with the reason, so a Pushover outage never stops the user from setting a schedule.

### Crates and modules

- `holo-config`: the keys `backup_min_free` and `backup_notify`, and `parse_size` with unit tests.
- `holo-backup`:
  - `run.rs`: the minimum check, the dry-run line and the summary;
  - `notify.rs`: the Pushover client, the messages and the length cut;
  - `schedule.rs`: `--scheduled`, `show`, and the test message;
  - `lib.rs`: the flag, and the start and end messages around `create`.
- `holo-http` gets no change.

### Complexity and errors

- Each function stays below cognitive complexity 10, and nothing panics.
- Notification errors are warnings only.

### Secrets

- In notification traffic, the token and user key travel only in the POST body to `https://api.pushover.net`, or to the debug test origin with no proxy. They never appear in a URL, a log line at any level, an error, or the service file.
- The service file holds no secret, because the variables come from `env.toml` when holo loads its config.
- `holo env` storage, the config archive and the export to stacks work as for every stored variable. The docs say so plainly.

## Risks / Trade-offs

- [The estimate comes from an older run, so a much bigger app can still pass the minimum] → as in 0.16.0. The minimum is a margin, not a guarantee.
- [A schedule set by an older holo sends no notifications] → `schedule show` says so, and the upgrade note gives the fix.
- [Pushover is down at night] → the backup is not affected. The journal holds the warning.

## Migration Plan

`docs/upgrade-notes.md`: to get notifications, set `backup_notify` and set the schedule again.

## Open Questions

None.
