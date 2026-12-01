# Tasks

Each task is one commit. Commit subjects follow AGENTS.md, for example `feat(backup): keep the newest runs`.

## 1. Preferences

- [ ] 1.1 Add `backup_remote`, `backup_keep_local` (default `2`) and `backup_keep_remote` (default `14`) to `crates/holo-config/src/key.rs` with the validation of the host-preferences delta (remote `name:` or `name:path`, relative path without `..`; counts 1 to 1000). Update the key count, the unit tests, the `HOLO_*` export test in `crates/holo/tests/cli.rs`, and the preference table in `docs/configuration.md`. Verify with `cargo test -p holo-config` and the CLI tests. Commit: `feat(config): add backup remote and retention preferences`.

## 2. Local retention

- [ ] 2.1 Add `crates/holo-backup/src/retention.rs` with the pure rules of "Local retention", "Runs that are not on the remote stay" and "Remote retention": newest N complete runs kept, newer runs and `.partial` folders kept, only run-time names touched, never a run that is not complete on the remote. Cover every scenario of the specs with unit tests. Commit: `feat(backup): decide which runs retention keeps`.
- [ ] 2.2 Apply local retention at the end of `holo backup create` (after a written run, not in a dry run): delete with a `· removed run <name>` note, warn and exit with 1 on a failed delete. Add the retention lines to the dry run. Move the host-name logic of `Manifest::new` into a shared function. Add end-to-end tests in `crates/holo/tests/backup.rs` for removal, failed runs not counting, other folders staying, the dry-run lines, and a delete that fails. Update the backup spec's "Run folder" and "Dry run" wording in `docs/backup.md` (new "Keep the newest runs" section) and add the retention note to `docs/upgrade-notes.md`. Commit: `feat(backup): keep only the newest runs in backup_dir`.

## 3. Upload to an rclone remote

- [ ] 3.1 Add `crates/holo-backup/src/rclone.rs`: the remote path join, running `rclone` with `--log-level NOTICE` (`INFO` with `-v`) in its own process group under the run's interrupt scope, stderr indented under the step, and the "install rclone or unset backup_remote" error. Unit-test the path join (`name:`, `name:path`, `name:path/`). Commit: `feat(backup): run rclone for the backup remote`.
- [ ] 3.2 Add `crates/holo-backup/src/remote.rs` with the upload of one run (copy without `manifest.toml`, `copyto` of the manifest, `check --one-way`), the list of complete and all run folders of the host, "upload what is missing" oldest first, and remote retention with `rclone purge`. Call it from `holo backup create` before local retention, so local retention sees what reached the remote. Add a fake `rclone` script to the backup tests that maps a remote to a local folder and can fail on request, and end-to-end tests for: upload after a run, catch-up after a failed upload, local runs kept while not uploaded (with the warning), remote retention touching only its host folder, an interrupted upload (no manifest on the remote), no `rclone` on PATH, and no rclone call without `backup_remote`. Write the "Copy runs to another place" section of `docs/backup.md` with the `rclone config` steps for Google Drive and a note on `crypt` remotes and on setting `hostname` per host. Commit: `feat(backup): upload runs to the backup remote`.
- [ ] 3.3 Add `holo backup upload` and `holo backup ls --remote [--host]` in `lib.rs`, with the backup lock for `upload` and none for `ls --remote`. End-to-end tests: upload by hand, nothing to upload, lock held, listing with an incomplete run, and both commands without `backup_remote`. Document both in `docs/backup.md`. Commit: `feat(backup): upload and list runs on the remote by hand`.
- [ ] 3.4 Add `holo backup download <run|latest> [--host]`: copy into `<run>.partial`, verify as `holo backup verify` does, rename. Refuse an existing local run and an incomplete remote run. End-to-end tests: download and restore of an older run, `latest`, `--host`, a damaged download that stays `.partial`, and both refusals. Document "Restore a run from the remote" in `docs/backup.md`, including that the next `holo backup create` removes an old downloaded run. Commit: `feat(backup): download runs from the remote`.

## 4. Schedule

- [ ] 4.1 Add `crates/holo-backup/src/schedule.rs` with pure renderers of `holo-backup.service` and `holo-backup.timer` (header line, `Type=oneshot`, `ExecStart`, `PATH`, `HOLO_CONFIG`, `OnCalendar` for daily and weekly with the optional time zone, `Persistent=true`) and the parsing of `--at` and `--day`. Unit-test the rendered files byte for byte and the invalid inputs. Commit: `feat(backup): render the backup timer and service`.
- [ ] 4.2 Add `holo backup schedule daily|weekly|off` and the show form: write the files atomically under `XDG_CONFIG_HOME`/`~/.config`, refuse files without holo's header, run `systemctl --user daemon-reload` and `enable --now` or `disable --now`, check and enable lingering with the warning on failure, and print schedule, next and last run. Add fake `systemctl` and `loginctl` scripts and end-to-end tests for: daily, weekly with time zone, replacing a schedule, a foreign file, no user systemd, linger refused, off, off without a schedule, and the show output with `-` for unknown values. Write the "Back up on a schedule" section of `docs/backup.md`, with `journalctl --user -u holo-backup` for logs and what to do after moving the holo binary. Commit: `feat(backup): schedule backups with a systemd user timer`.

## 5. Finish

- [ ] 5.1 Update `AGENTS.md` (the new modules of `crates/holo-backup` and the fake `rclone`, `systemctl` and `loginctl` in the test list), the README roadmap (remove scheduling, retention and upload; keep encryption as an rclone `crypt` note), and `docs/README.md` if a new term needs a definition. Verify with `mise run links`. Commit: `docs(backup): describe scheduled and remote backups`.
- [ ] 5.2 Check the TUI palette lists `backup schedule`, `backup upload`, `backup download` and `ls --remote` with their fields, and that the commands that change things need confirmation as the TUI's rules say; add a palette test if one is missing. Commit only if code or tests change: `test(tui): cover the backup schedule commands`.
- [ ] 5.3 Run `openspec validate --all --strict` and `mise run ci`, and fix what they find.

## Workflow follow-up

- Opus and Fable review the implementation before anything runs on the server.
- Sync the delta specs into `openspec/specs/` and archive the change in the same PR.
- Server check with a release binary, using a throwaway rclone remote of type `local` (no Google account needed) plus one real Drive upload when the user approves.
