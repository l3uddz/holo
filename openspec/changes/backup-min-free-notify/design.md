# Design

## Context

- `run.rs` builds an `Estimate` from the newest healthy local run, and `check_free_space` fails when the estimate is larger than the free space (0.16.0). The dry run prints the free space and the estimate.
- `schedule.rs` writes `holo-backup.service` with `ExecStart=<holo> backup create`, and `schedule show` reads the timer and the last result from systemd.
- `holo-http` gives an `Agent` with TLS and no redirects, the `Secret` type, `describe` for errors without URLs, and `test_origin` for debug-only test servers.
- `holo env` stores variables in `env.toml` (mode 0600) and exports them to holo's child processes. `CLOUDFLARE_API_TOKEN` already uses it.

## Decisions

### `backup_min_free`

- **Key.** The key lives in `holo-config/src/key.rs`, with no default. Validation accepts a whole number with the suffix `K`, `M`, `G` or `T`, each optionally followed by `iB`, in binary units. It also accepts a plain number of bytes.
  - It refuses anything else, and names the accepted forms.
  - `holo config get` shows the value as the user typed it.
- **Parsing.** A small `parse_size` in `holo-config` turns the value into bytes. `holo-backup` reads it through a `Config` accessor, the same way `backup_keep_local` is read.
- **Check.** `run.rs` runs one check before the first stop:
  - `after = free - estimate`, with saturating subtraction; the estimate is 0 when there is none.
  - When `estimate > free`, the 0.16.0 error stays as it is: the run cannot fit.
  - Otherwise, when `after < min_free`, holo logs a warning: `skipped the backup: backup_dir would have <after> free after this run, less than backup_min_free <min>. Free space, or lower backup_min_free`. Then it exits with 1.
  - A skip returns a typed `Skipped` error, so that the binary prints it as a warning, not as `✗`, and the scheduled path can tell a skip from a failure.
- **Dry run.** It prints `· <free> free at <dir>, estimated run size <estimate>, <after> left after the run`. When the real run would skip, it warns `! the run would be skipped: …` with the same sizes, and still exits 0.
- **Nothing else runs on a skip.** A skipped run uploads nothing and removes nothing. Retention and uploads happen only after a written run, as now.

### `--scheduled` and the service file

- `holo backup create` gets a hidden `--scheduled` flag. The service file's `ExecStart` becomes `<holo> backup create --scheduled`.
- The TUI palette leaves the flag out, because it is hidden.
- `schedule show` reads `ExecStart` from `systemctl --user show holo-backup.service -p ExecStart`. When that lacks `--scheduled` and `backup_notify` is set, it notes `the schedule was set by an older holo and sends no notifications; run holo backup schedule <daily|weekly> again`.
- `schedule show` adds the line `notify: pushover` or `notify: off`.

### Notifications

- **Module.** A new module `holo-backup/src/notify.rs` with a `Notifier`. `Notifier::from_config(config, scheduled)` returns `None` unless the run is scheduled and `backup_notify` is `pushover`.
- **Credentials.** The token and user key come from the environment that holo already loads from `holo env`, as `PUSHOVER_APP_TOKEN` and `PUSHOVER_USER_KEY`, and are kept as `Secret`.
  - When either is missing, holo warns once, `backup_notify is pushover, but PUSHOVER_APP_TOKEN or PUSHOVER_USER_KEY is not set; set them with holo env set`, and the backup goes on.
- **Request.** `POST https://api.pushover.net/1/messages.json` with a form body: `token`, `user`, `title`, `message` and `priority`.
  - The body travels only to that origin, with `holo_http::agent(false)`. Redirects are not followed, and the timeout is 10 s.
  - Debug builds read `HOLO_PUSHOVER_API` through `test_origin` for the tests.
  - A status other than 200, or a JSON body without `"status":1`, counts as a failure. holo warns `could not send the Pushover notification: <describe or status>`. The warning never names the URL, the body or the secrets.
- **Messages.**
  - **Titles:** `Backup started on <host>`, `Backup finished on <host>`, `Backup failed on <host>`, `Backup skipped on <host>` and `Backup interrupted on <host>`. `<host>` is the host name that the remote folder already uses.
  - **Start body:** the run name and the apps, such as `20261202T030000Z · 3 apps: plex, sonarr, radarr`.
  - **End body:** one fact per line:
    - the run and its duration (`20261202T030000Z in 14m 02s`);
    - the apps and the run size (`3 apps, 38.4 GiB`);
    - the failed apps, if any (`failed: plex (archive error)`);
    - the upload (`uploaded to the remote`, `upload failed: <reason>`, or `no remote`);
    - the runs removed (`removed 1 local run, 1 remote run`);
    - the free space (`backup_dir has 120.3 GiB free`).
  - **Length:** holo cuts the body to 1,024 characters, Pushover's limit, and ends it with `…` when it cuts.
  - **Priority:** finished uses 0. Failed, skipped and interrupted use 1.
- **Collecting the facts.** `run.rs` and `remote.rs` already know each fact. A small `Summary` struct collects them as the run goes, and is filled in on every exit path. The summary is only built when a `Notifier` exists.
- **Interrupt.** When a signal ends a scheduled run, holo sends the interrupted message after its cleanup, within the same 10 s timeout, and then exits as now. A second signal skips the message.
- **Test message.** `schedule daily|weekly` sends `holo notifications work on <host>` before it writes any file, when `backup_notify` is set. When the test fails, holo fails with the reason and changes no file.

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

- The token and user key travel only in the POST body to `https://api.pushover.net`, never in a URL, a log line, an error, or the service file.
- The service file holds no secret, because the variables come from `env.toml` when holo loads its config.

## Risks / Trade-offs

- [The estimate comes from an older run, so a much bigger app can still pass the minimum] → as in 0.16.0. The minimum is a margin, not a guarantee.
- [A schedule set by an older holo sends no notifications] → `schedule show` says so, and the upgrade note gives the fix.
- [Pushover is down at night] → the backup is not affected. The journal holds the warning.

## Migration Plan

`docs/upgrade-notes.md`: to get notifications, set `backup_notify` and set the schedule again.

## Open Questions

None.
