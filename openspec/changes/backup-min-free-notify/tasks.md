# Tasks

Each task is one commit. Commit subjects follow AGENTS.md.

## 1. Minimum free space

- [ ] 1.1 Add `backup_min_free` and `backup_notify` to `holo-config/src/key.rs`, with validation, `parse_size` and its unit tests, a `Config` accessor, and the key list in `docs/configuration.md`. Commit: `feat(config): add backup_min_free and backup_notify`.
- [ ] 1.2 Add the minimum check and the dry-run line in `holo-backup/src/run.rs`, with the typed skip that the binary prints as a warning and that exits with 1. End-to-end tests in `crates/holo/tests/backup.rs` with `HOLO_TEST_FREE_SPACE` cover: skip, enough margin, no estimate, a run that cannot fit, and the dry run. Describe it in `docs/backup.md`, with the skip under "If something goes wrong". Commit: `feat(backup): skip a backup that would leave too little free space`.

## 2. Notifications

- [ ] 2.1 Add the hidden `--scheduled` flag, write it in the service file, and extend `schedule show` with the `notify:` line and the note about an older service file. Update the tests that pin the service file. Commit: `feat(backup): mark runs that the timer starts`.
- [ ] 2.2 Add `holo-backup/src/notify.rs`: the Pushover client (debug-only `HOLO_PUSHOVER_API`), the messages, the length cut, the summary filled on every exit path including skip and interrupt, the test message in `schedule daily|weekly`, and the warnings. End-to-end tests run a local fake Pushover server, in the way of the fakes in `crates/holo/tests/update.rs` or `access.rs`. They cover: start and finish, failed app, skip, an unreachable or redirecting server, missing credentials, a manual run that sends nothing, the test message failing before any file changes, and that no secret appears in stderr or in the service file. Commit: `feat(backup): send Pushover notifications for scheduled backups`.
- [ ] 2.3 Docs:
  - `docs/backup.md`: a section on notifications, covering setup with `holo env set` and `holo config set backup_notify pushover`, what each message holds, and "If something goes wrong".
  - `docs/upgrade-notes.md`: setting the schedule again.
  - AGENTS.md: `notify.rs`, and `HOLO_PUSHOVER_API` in the debug-only variables and in the secrets rules.

  Commit: `docs(backup): describe the minimum free space and notifications`.

## 3. Checks

- [ ] 3.1 Run `openspec validate --all --strict` and `mise run ci`, and fix what they find.
