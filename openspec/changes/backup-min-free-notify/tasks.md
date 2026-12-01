# Tasks

Each task is one commit. Commit subjects follow AGENTS.md.

## 1. Minimum free space

- [x] 1.1 Add `backup_min_free` and `backup_notify` to `holo-config/src/key.rs`, with validation, a checked `parse_size` and its unit tests (zero, overflow, each unit), a `holo config set/get` test in `crates/holo/tests/cli.rs`, a `Config` accessor, and the key list in `docs/configuration.md`. Commit: `feat(config): add backup_min_free and backup_notify`.
- [x] 1.2 Add the minimum check and the dry-run line in `holo-backup/src/run.rs`, with the typed skip that the binary prints as a warning and that exits with 1. End-to-end tests in `crates/holo/tests/backup.rs` with `HOLO_TEST_FREE_SPACE` cover: skip, the exact boundary (goes on), enough margin, a first run, a run that cannot fit, and a dry run that would skip with a remote and an old run (no actions listed). Describe it in `docs/backup.md`, with the skip under "If something goes wrong". Commit: `feat(backup): skip a backup that would leave too little free space`.

## 2. Notifications

- [ ] 2.1 Add the hidden `--scheduled` flag, write it in the service file, and extend `schedule show` with the `notify:` line and the note about an older service file. Update the tests that pin the service file. Commit: `feat(backup): mark runs that the timer starts`.
- [ ] 2.2 Add `holo-backup/src/notify.rs`: the Pushover client (debug-only `HOLO_PUSHOVER_API`), the messages, the length cut, the summary filled on every exit path including skip and interrupt, the test message in `schedule daily|weekly`, and the warnings. End-to-end tests run a local fake Pushover server, in the way of the fakes in `crates/holo/tests/update.rs` or `access.rs`. They cover:
  - start and finish;
  - a failed app;
  - skip;
  - a held lock and a planning error (one failure message, exit 1);
  - interrupt during archiving and during the upload (exit 130 or 143, the saved-run text);
  - this run's failed upload, an older failed upload, and failed retention after a good upload;
  - an unreachable server, a redirecting server, and a recording proxy that receives nothing;
  - missing credentials;
  - credentials only in `env.toml`;
  - a manual run that sends nothing;
  - a failed test message that only warns;
  - a long host name cut in the title;
  - no secret in stdout or stderr at `-vv`, or in the service file. Commit: `feat(backup): send Pushover notifications for scheduled backups`.
- [ ] 2.3 Docs:
  - `docs/backup.md`: a section on notifications, covering setup with `holo env set` and `holo config set backup_notify pushover`, that the credentials, like every `holo env` value, sit in `env.toml`, go into the config archive and reach stacks and plugins, what each message holds, that a scheduled skip shows as `failed` in `schedule show` and `skipped` in Pushover, and "If something goes wrong".
  - `docs/upgrade-notes.md`: setting the schedule again.
  - AGENTS.md: `notify.rs`, and `HOLO_PUSHOVER_API` in the debug-only variables and in the secrets rules.

  Commit: `docs(backup): describe the minimum free space and notifications`.

## 3. Checks

- [ ] 3.1 Run `openspec validate --all --strict` and `mise run ci`, and fix what they find.
